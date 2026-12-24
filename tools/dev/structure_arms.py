#!/usr/bin/env python3
"""Fixed structure options over the active dev set (dev-A): every option (temporal pattern x cadence
depth) coded as a whole-stream arm, scored against one base arm, with the per-clip oracle over
the options (docs/handoff/structure-model.md, step A).

    python3 tools/dev/structure_arms.py run --codec h264 --preset veryfast --binary BIN \\
        --arm F10:flat=rate.structure_force=1,rate.cadence_depth_scale=1.0 --arm ... \\
        [--base-arm F10] [--base-param a.b=v ...] [--half 0|1] [--name NAME] [--json OUT]
    python3 tools/dev/structure_arms.py judge RUN [--base-arm F10] [--json OUT]

- **Jobs:** the screens' benchmark CBR jobs (`devscreen.screen_jobs`: the 4-rung ladder, 150
  frames), one family per arm, each the base parameters plus the arm's, all coded by one build.
  `--half` keeps every other clip of each content class (0 or 1): a stratified half pool.
- **Encodes (this PC):** the instruction fast loop (`localscreen.py fastloop`, `--workers`
  CPUs off the timing cores): every encode's user-space instructions under perf, the CPU
  figure of the SAME encodes the quality comes from.
- **Scores (this PC's GPU):** pool_ab's scorer (`pool_ab.score`: the standard scorer, every
  frame's PSNR-YUV, VMAF v1, MS-SSIM; one bounded scoring pass at a time).
- **Judge:** per clip and arm, BD-J against the base arm (`devscreen.clip_quality`), the
  instruction log ratio over the clip's ladder and score = dJ + k dCPU (k the rung's front
  slope, eval/configs/front_k.json); pooled with a 95 % interval and per class; the per-clip
  oracle over the arms (the base included, at 0) and each arm's share of per-clip wins; the
  per-clip oracle within each arm group (`--arm NAME:GROUP=...`: one temporal pattern's
  allocation patterns, what allocation alone is worth) and across all.
"""

from __future__ import annotations

import argparse
import json
import math
import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

import numpy as np

REPO = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(REPO / "tools" / "dev"), str(REPO / "tools" / "bench"), str(REPO / "eval")]
import devscreen  # noqa: E402
import plan  # noqa: E402
import localscreen  # noqa: E402
import pool_ab  # noqa: E402
from nceval import devclips, legacy_layers  # noqa: E402

FRONT_K = REPO / "eval" / "configs" / "front_k.json"
ENCODE_MEMORY = "8G"
#: While this file exists no scoring pass starts (the coordinator lends the GPU scorer).
SCORING_HOLD = Path.home() / "nanocodec-data" / "scratch" / "structure-model" / "scoring.hold"
#: The clips the dev store keeps longer than a run codes, cut once (`stage_clip`).
CUT_STORE = Path.home() / "nanocodec-data" / "scratch" / "structure-model" / "clips-cut"


def front_k(codec: str, preset: str) -> float:
    return json.loads(FRONT_K.read_text())["rungs"][codec][preset]["k"]


def family(codec: str, preset: str, arm: str) -> str:
    return f"nanocodec-{codec}@{preset}~{arm}"


def half_pool(clips: list[dict], half: int, parts: int = 2) -> list[dict]:
    """Every `parts`-th clip of each content class from the `half`-th, by name: a stratified
    half (or quarter, ...) of the pool."""
    out = []
    for cls in sorted({c["content_class"] for c in clips}):
        members = sorted((c for c in clips if c["content_class"] == cls), key=lambda c: c["name"])
        out += members[half::parts]
    return out


def stage_clip(clip: dict, stage: Path, frames: int) -> None:
    """The clip in the run's stage: a link to the dev screen's clip where it holds exactly the
    coded frames (the local encoder checks the raw size, `box.encode_job` V9), else a copy cut
    to them (the dev store keeps some clips at 600 frames; pool_ab's box store cuts its own)."""
    file = f"{clip['name']}.yuv.zst"
    if clip.get("stage_path"):  # a clip set's own staged clip (structure_fps_clips.py)
        (stage / file).symlink_to(clip["stage_path"])
        return
    source = pool_ab.fit_gate.DEV_CLIPS / f"{clip.get('source', clip['name'])}.yuv.zst"
    coded = min(frames, clip["frames_available"])
    size = clip["width"] * clip["height"] * 3 // 2 * coded
    with open(source, "rb") as given:
        raw = subprocess.run(["zstd", "-q", "-dc"], stdin=given, capture_output=True,
                             check=True).stdout
    if clip.get("dup"):
        raw = duplicated(raw, clip["width"] * clip["height"] * 3 // 2, coded, clip["dup"],
                         clip.get("dup_noise", 0.0), clip["width"] * clip["height"])
    elif len(raw) == size:
        (stage / file).symlink_to(source)
        return
    # One cut copy per clip and length, shared by every run (disk: 2.4 GB a whole-pool run).
    cut = CUT_STORE / f"{frames}" / file
    if not cut.exists():
        cut.parent.mkdir(parents=True, exist_ok=True)
        part = cut.with_name(f"{file}.{os.getpid()}.part")
        subprocess.run(["zstd", "-q", "-1", "-T4", "-f", "-o", str(part)], input=raw[:size],
                       check=True)
        part.rename(cut)
    (stage / file).symlink_to(cut)


def duplicated(raw: bytes, frame_size: int, frames: int, every: int,
               noise: float = 0.0, luma: int = 0) -> bytes:
    """`frames` pictures of `raw` with every `every`-th one a copy of the one before it: a
    lower-rate camera delivered at the stream's rate, as the frame-hold tests make it
    (repeat share 1 / every). With `noise`, each copy carries fresh Gaussian sensor noise of
    that sigma (luma levels; half on chroma; `luma` samples of luma per picture): a noisy
    camera's near-repeats, which hold does not see as exact."""
    out, source = [], 0
    rng = np.random.default_rng(every)
    for position in range(frames):
        if position and position % every == 0:
            if noise > 0:
                previous = np.frombuffer(out[-1], np.uint8).astype(np.float32)
                sigma = np.full(previous.size, noise / 2, np.float32)
                sigma[:luma] = noise
                noisy = previous + rng.standard_normal(previous.size, np.float32) * sigma
                out.append(np.clip(np.rint(noisy), 0, 255).astype(np.uint8).tobytes())
            else:
                out.append(out[-1])
        else:
            out.append(raw[source * frame_size:(source + 1) * frame_size])
            source += 1
    return b"".join(out)


def duplicated_clips(clips: list[dict], levels: list[int], classes: list[str],
                     per_class: int, noise: float = 0.0) -> list[dict]:
    """Held-stream versions of a class-stratified selection (`per_class` clips of each of
    `classes`, every n-th by name), at each duplication level: same family (folds kept)."""
    out = []
    for cls in classes:
        members = sorted((c for c in clips if c["content_class"] == cls), key=lambda c: c["name"])
        step = max(1, len(members) // per_class)
        for clip in members[::step][:per_class]:
            suffix = f"n{noise:g}".replace(".", "p") if noise else ""
            out += [{**clip, "name": f"{clip['name']}-dup{every}{suffix}",
                     "source": clip["name"], "dup": every, "dup_noise": noise}
                    for every in levels]
    return out


def history_jobs(a, base_family: str) -> list[dict]:
    """The benchmark history run `a.history`'s jobs of the codec and preset (its 600-frame
    clips with a key every 150, and the single-key `~k600` family), each in our base family
    with the base parameters, as the benchmark re-runs them (held-out clips never fitted: the
    generalisation check)."""
    out = []
    for job in json.loads((a.history / "jobs.json").read_text()):
        if not job["family"].startswith(base_family + "~"):
            continue
        # The stored command as the benchmark's own readers re-run it with a newer binary
        # (nceval.legacy_layers: the legacy `--temporal-layers 1` meant the preset's own
        # structure and is dropped for commands planned before exact counts).
        argv, _ = legacy_layers.current_argv(job["argv"], job["history_commit"])
        suffix = "~k600" if job["family"].endswith("~k600") else ""
        rung = job["rung"]
        out.append({**{k: v for k, v in job.items() if k not in ("history_commit",)},
                    "family": base_family, "kind_suffix": suffix,
                    "id": f"{base_family}|{job['input']}|cbr{rung}{suffix}",
                    "argv": [argv[0], *devscreen.with_params(argv[1:], a.base_param)]})
    return out


def clip_rates(job: dict, clip: dict) -> dict | None:
    """`job` at the clip set's own rate for its rung (`kbps`, structure_fps_clips.py: e.g.
    half the 30 fps rate for a decimated clip), None for a rung the set does not code; the
    job as planned for a clip without its own rates."""
    rates = clip.get("kbps")
    if not rates:
        return job
    kbps = rates.get(str(job["rung"]))
    if kbps is None:
        return None
    argv = list(job["argv"])
    for flag in ("--bitrate", "--peak-bitrate"):
        argv[argv.index(flag) + 1] = str(kbps)
    return {**job, "kbps": kbps, "argv": argv}


def load_clips(a) -> list[dict]:
    """The active dev set's clips at `a.frames`, or a clip set's (`--clip-set`) as they are,
    dev-set clips only (a derived clip by its `source`)."""
    if getattr(a, "clip_set", None):
        clips = json.loads(a.clip_set.read_text())
        devclips.check_unsealed(clips)
        return clips
    return pool_ab.pool_clips(a.frames)


FOLD_PARAM = "rate.structure_model_fold="


def fold_map(path: Path | None) -> dict | None:
    """The `--fold-map` read: `None` without one. A map given is a held-out run: an empty
    map is an error, never "no map" (it would score every clip with set 0)."""
    if path is None:
        return None
    folds = json.loads(path.read_text())
    if not folds:
        raise SystemExit(f"{path}: an empty fold map")
    return folds


def fold_set(folds: dict | None, family: str) -> str:
    """The tree set a clip of source family `family` is coded with: the one fitted without
    its fold (`--fold-map`), 0 without a map. With a map, a family it lacks and any set but
    a positive integer are errors: set 0, fitted on every family, would score the clip
    in-sample."""
    if folds is None:
        return "0"
    if family not in folds:
        raise SystemExit(f"--fold-map holds no fold for source family {family!r}")
    value = folds[family]
    if isinstance(value, bool) or not isinstance(value, int) or value < 1:
        raise SystemExit(f"--fold-map: family {family!r} maps to {value!r}, not a held-out "
                         "set (a positive integer)")
    return str(value)


def check_fold_sets(jobs: list[dict]) -> None:
    """Reject a held-out run any of whose encodes read another tree set than the one recorded
    for its clip (`structure_set`), or none: every encode under rate control chooses its
    structure with the learned model. The encoder refuses a set its table lacks, so a set it
    was asked for is the set it read."""
    for job in jobs:
        expected = job.get("structure_set")
        if expected is None:
            continue
        if float(expected) < 1:
            raise SystemExit(f"{job['id']}: set {expected} recorded: set 0 is never held out")
        used = [arg.removeprefix(FOLD_PARAM) for arg in job["argv"] if arg.startswith(FOLD_PARAM)]
        if [float(u) for u in used] != [float(expected)]:
            raise SystemExit(f"{job['id']}: tree set {used or ['0 (none asked)']} read, "
                             f"set {expected} recorded for its clip: not held out")


def base_family_jobs(a, base_family: str, clips: list[dict]) -> list[dict]:
    """The base family's jobs: the benchmark's CBR ladder, or with `--mode qp` the codec's
    fixed-quantizer points (plan.quantizers and the anchor's ends), each point's quantizer as
    its rung so the judge pairs the arms' points by it."""
    if a.mode == "cbr":
        return [j for j in devscreen.screen_jobs(a.codec, a.preset, [], a.base_param, clips)
                if j["family"] == base_family]
    jobs = plan.plan(clips, [base_family], "qp", list(plan.LADDER_720P30), devscreen.SHORT,
                     devscreen.KEYINT, long_frames=devscreen.LONG)
    return [{**j, "rung": j["qp"], "unit": j["input"],
             "argv": devscreen.with_params(j["argv"], a.base_param)}
            for j in jobs if j["family"] == base_family]


def make_run(a, clips: list[dict], arms: dict[str, list[str]]) -> Path:
    run = pool_ab.ROOT / a.name
    (run / "stage" / "clips").mkdir(parents=True)
    (run / "series" / localscreen.SERIES).mkdir(parents=True)
    (run / "bin").mkdir()
    name = f"nanocodec-{devscreen.fleet.sha256(a.binary)[:12]}"
    shutil.copy2(a.binary, run / "bin" / name)
    binary = run / "bin" / name
    binary_sha256 = devscreen.fleet.sha256(binary)
    coded = {c["name"]: c["frames_available"] for c in clips}
    base_family = f"nanocodec-{a.codec}@{a.preset}"
    if a.history:
        base_jobs = history_jobs(a, base_family)
    else:
        base_jobs = base_family_jobs(a, base_family, clips)
    # `{FOLD}` in an arm's parameters: the tree set fitted without the clip's source-family
    # fold (`--fold-map`, eval/learned/structure_train.py), so each clip is judged held out.
    folds = fold_map(a.fold_map)
    clip_family = {c["name"]: c.get("family") or c["name"] for c in clips}
    by_name = {c["name"]: c for c in clips}
    jobs = []
    for job in base_jobs:
        if not a.history:
            job = clip_rates(pool_ab.window(job, coded[job["input"]]), by_name[job["input"]])
            if job is None:
                continue
        clip_set = fold_set(folds, clip_family.get(job["input"], job["input"]))
        held_out = {"structure_set": clip_set} if folds is not None else {}
        for arm, params in arms.items():
            params = [p.replace("{FOLD}", clip_set) for p in params]
            fam = family(a.codec, a.preset, arm) + job.get("kind_suffix", "")
            jobs.append({**job, **held_out, "family": fam,
                         "id": f"{a.name}/" + job["id"].replace(base_family, fam, 1),
                         "argv": [f"{{BIN}}/{name}",
                                  *devscreen.with_params(job["argv"][1:], params)],
                         "binary_source": str(binary),
                         "binary_sha256": binary_sha256})
    (run / "jobs.json").write_text(json.dumps(jobs, indent=0) + "\n")
    if a.history:
        for clip in sorted({j["input"] for j in base_jobs}):
            file = f"{clip}.yuv.zst"
            (run / "stage" / "clips" / file).symlink_to(
                (a.history / "stage" / "clips" / file).resolve())
    for clip in clips if not a.history else []:
        stage_clip(clip, run / "stage" / "clips", a.frames)
    (run / "arm.json").write_text(json.dumps({
        "codec": a.codec, "preset": a.preset, "arms": arms, "base_params": a.base_param,
        "binary": str(a.binary), "binary_sha256": binary_sha256,
        "clips": len(clips), "half": a.half, "base_arm": a.base_arm, "groups": a.groups,
        "history": str(a.history) if a.history else None},
        indent=1) + "\n")
    return run


#: An arm whose name or group says flat must force flat: a preset whose default structure is
#: adaptive (H.264, AV1 veryfast: L1T3) is not flat (2026-12-09).
FLAT_FORCES = ("rate.structure_force=1", "rate.structure_force_rest=1", "layers.count=1")


def check_flat_arms(arms: dict[str, list[str]], groups: dict[str, str]) -> None:
    """Refuse an arm named or grouped flat that does not force a flat structure."""
    for name, params in arms.items():
        flat = "flat" in name.lower() or "flat" in groups.get(name, "").lower()
        if flat and not any(p in FLAT_FORCES for p in params):
            raise SystemExit(f"arm {name}: named flat but forces no flat structure "
                             f"(add {FLAT_FORCES[0]} or layers.count=1)")


def prepare_resume(run: Path, binary: Path) -> None:
    """A run picked up again: its binary copy back if it went (the same build only), and the
    encode records whose stream is gone and never scored dropped, so they are coded again
    rather than left without a figure (2026-12-09: 301 encodes lost that way)."""
    jobs = json.loads((run / "jobs.json").read_text())
    source = Path(jobs[0]["binary_source"])
    if not source.exists():
        if devscreen.fleet.sha256(binary) != jobs[0]["binary_sha256"]:
            raise SystemExit(f"{run.name}: its binary copy is gone and --binary is another build")
        source.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(binary, source)
    series = run / "series" / localscreen.SERIES
    encodes, scores = series / "encodes.jsonl", series / "scores.jsonl"
    if not encodes.exists():
        return
    scored = ({json.loads(line)["id"] for line in scores.read_text().splitlines() if line}
              if scores.exists() else set())
    streams = series / "streams"
    have = {p.name for p in streams.iterdir()} if streams.exists() else set()
    def stream_kept(job_id: str) -> bool:
        stem = job_id.replace("/", "_").replace("|", "_")
        return any(name.startswith(stem) for name in have)
    kept = [line for line in encodes.read_text().splitlines() if line
            and (json.loads(line)["id"] in scored or stream_kept(json.loads(line)["id"]))]
    dropped = len(encodes.read_text().splitlines()) - len(kept)
    if dropped:
        encodes.write_text("".join(line + "\n" for line in kept))
        print(f"{run.name}: {dropped} encodes without a stream or a score are coded again",
              flush=True)


#: Matched-arm header check: clips read per arm and rung.
MATCHED_CLIPS = 3
#: Frame-header quantizer fields as ffmpeg's trace_headers prints them.
TRACE_VALUE = r"{}\s+[01]+\s+=\s+(-?\d+)"


def header_quantizers(stream: Path, codec: str) -> list[int]:
    """Each picture's quantizer as its headers signal it (ffmpeg trace_headers): AV1
    base_q_idx, H.264 / HEVC slice QP (26 + the picture's initial QP + slice_qp_delta, first
    slice of each picture)."""
    log = subprocess.run(["ffmpeg", "-hide_banner", "-loglevel", "trace", "-i", str(stream),
                          "-c", "copy", "-bsf:v", "trace_headers", "-f", "null", "-"],
                         capture_output=True, text=True).stderr.splitlines()
    value = lambda name, line: int(re.search(TRACE_VALUE.format(name), line).group(1))
    if codec == "av1":
        return [value("base_q_idx", line) for line in log if re.search(r"\bbase_q_idx\b", line)]
    init_name = "pic_init_qp_minus26" if codec == "h264" else "init_qp_minus26"
    out, init, first = [], 0, True
    for line in log:
        if re.search(rf"\b{init_name}\b", line):
            init = value(init_name, line)
        if re.search(r"\bfirst_mb_in_slice\b", line):
            first = value("first_mb_in_slice", line) == 0
        if re.search(r"\bfirst_slice_segment_in_pic_flag\b", line):
            first = value("first_slice_segment_in_pic_flag", line) == 1
        if re.search(r"\bslice_qp_delta\b", line) and first:
            out.append(26 + init + value("slice_qp_delta", line))
    return out


def check_matched(run: Path, codec: str, preset: str, pair: list[str]) -> None:
    """Refuse to score a run whose two 'matched' arms do not signal the same quantizer at every
    picture: their streams' headers are read on the first clips at every rung (2026-12-09: a
    fixed-QP pair derived as matched from the code differed by the cadence scale, 152 against
    167 on every odd AV1 picture, and was reported as matched)."""
    jobs = json.loads((run / "jobs.json").read_text())
    streams = run / "series" / localscreen.SERIES / "streams"
    names = {p.name: p for p in streams.iterdir()}
    families = [family(codec, preset, arm) for arm in pair]
    clips = sorted({j["input"] for j in jobs})[:MATCHED_CLIPS]
    for clip in clips:
        for rung in sorted({j["rung"] for j in jobs if j["input"] == clip}):
            read = []
            for fam in families:
                job = next(j for j in jobs if j["family"] == fam and j["input"] == clip
                           and j["rung"] == rung)
                stem = job["id"].replace("/", "_").replace("|", "_")
                path = next(p for n, p in names.items() if n.startswith(stem))
                read.append(header_quantizers(path, codec))
            if read[0] != read[1] or not read[0]:
                raise SystemExit(f"--matched {','.join(pair)}: {clip} rung {rung}: the headers "
                                 f"differ: {read[0][:16]} against {read[1][:16]}")
            print(f"matched {','.join(pair)} {clip} rung {rung}: {read[0][:16]}", flush=True)


def encode(run: Path, workers: int, count: bool = True) -> None:
    """The run's encodes; `count` their instructions (not where perf cannot)."""
    command = ["systemd-run", "--user", "--scope", "--quiet", "-p", f"MemoryMax={ENCODE_MEMORY}",
               "nice", "-n", "10", sys.executable, str(REPO / "tools" / "bench" / "localscreen.py"),
               "fastloop", str(run), "--workers", str(workers), *([] if count else ["--no-count"])]
    subprocess.run(command, check=True)


def instructions(run: Path) -> dict[tuple[str, str], dict[int, float]]:
    """{(family, clip): {rung: instructions}} from the fast loop's records."""
    jobs = {j["id"]: j for j in json.loads((run / "jobs.json").read_text())}
    out: dict[tuple[str, str], dict[int, float]] = {}
    path = run / "series" / localscreen.SERIES / "encodes.jsonl"
    for rec in localscreen.read_records(path):
        job = jobs.get(rec.get("id"))
        if job and rec.get("instructions"):
            out.setdefault((job["family"], job["input"]), {})[job["rung"]] = rec["instructions"]
    return out


def judge(run: Path, base_arm: str | None = None, suffix: str = "") -> dict:
    meta = json.loads((run / "arm.json").read_text())
    codec, preset = meta["codec"], meta["preset"]
    base_arm = base_arm or meta["base_arm"]
    k = front_k(codec, preset)
    jobs = json.loads((run / "jobs.json").read_text())
    check_fold_sets(jobs)
    classes = {j["input"]: j.get("class", "") for j in jobs}
    points = devscreen.load_points(run)
    counts = instructions(run)
    base = family(codec, preset, base_arm) + suffix
    per_arm: dict[str, dict[str, tuple[float, float]]] = {}
    for arm in meta["arms"]:
        if arm == base_arm:
            continue
        cand = family(codec, preset, arm) + suffix
        quality, _ = devscreen.clip_quality(points, base, cand)
        rows = {}
        for clip, dj in quality.items():
            b, c = counts.get((base, clip), {}), counts.get((cand, clip), {})
            common = set(b) & set(c)
            if not isinstance(dj, float) or not common:
                continue
            rows[clip] = (dj, math.log(sum(c[r] for r in common) / sum(b[r] for r in common)))
        per_arm[arm] = rows
    clips = sorted(set.intersection(*(set(r) for r in per_arm.values()))) if per_arm else []

    def score(dj: float, dcpu: float) -> float:
        return devscreen.pct(dj) + k * devscreen.pct(dcpu)

    def stats(values: list[float]) -> tuple[float, float]:
        v = np.array(values)
        return float(v.mean()), float(1.96 * v.std(ddof=1) / math.sqrt(v.size))

    table = {}
    for arm, rows in per_arm.items():
        s_mean, s_half = stats([score(*rows[c]) for c in clips])
        dj, dcpu, _ = devscreen.aggregate(np.array([rows[c][0] for c in clips]),
                                          np.array([rows[c][1] for c in clips]), k)
        table[arm] = {"dj": dj, "dcpu": dcpu, "score": s_mean, "half": s_half,
                      "classes": {cls: float(np.mean([score(*rows[c]) for c in clips
                                                      if classes[c] == cls]))
                                  for cls in sorted({classes[c] for c in clips})}}
    arms = [base_arm, *per_arm]
    best: dict[str, str] = {}
    oracle: dict[str, float] = {}
    for c in clips:
        scores = {base_arm: 0.0, **{a: score(*per_arm[a][c]) for a in per_arm}}
        best[c] = min(scores, key=scores.get)
        oracle[c] = scores[best[c]]
    groups = meta.get("groups", {})
    within = {}
    for group in sorted(set(groups.values())):
        members = [a for a in arms if groups.get(a) == group]
        within[group] = {"arms": members, "oracle": stats([
            min(0.0 if a == base_arm else score(*per_arm[a][c]) for a in members)
            for c in clips]) if clips else None}
    out = {"run": str(run), "codec": codec, "preset": preset, "k": k, "base_arm": base_arm,
           "within": within,
           "clips": len(clips), "missing": sorted(set(classes) - set(clips)), "arms": table,
           "oracle": stats(list(oracle.values())) if clips else None,
           "oracle_classes": {cls: float(np.mean([oracle[c] for c in clips if classes[c] == cls]))
                              for cls in sorted({classes[c] for c in clips})},
           "wins": {a: sum(1 for c in clips if best[c] == a) / max(1, len(clips)) for a in arms},
           "per_clip": {c: {"class": classes[c], "best": best[c],
                            **{a: [devscreen.pct(per_arm[a][c][0]),
                                   devscreen.pct(per_arm[a][c][1])] for a in per_arm}}
                        for c in clips}}
    print(f"{codec} {preset}: {len(clips)} clips judged against {base_arm} (k {k}); "
          f"{len(out['missing'])} without a figure")
    print(f"{'arm':8} {'dJ %':>7} {'dCPU %':>7} {'score [95 %]':>22} {'wins':>5}")
    for arm, line in table.items():
        print(f"{arm:8} {line['dj']:+7.2f} {line['dcpu']:+7.2f} {line['score']:+8.2f} "
              f"[{line['score'] - line['half']:+.2f}, {line['score'] + line['half']:+.2f}] "
              f"{out['wins'][arm]:5.2f}")
    print(f"{base_arm:8} {0:+7.2f} {0:+7.2f} {0:+8.2f} {'':13} {out['wins'][base_arm]:5.2f}")
    if out["oracle"]:
        print(f"oracle per clip, all arms: {out['oracle'][0]:+.2f} [+-{out['oracle'][1]:.2f}]")
    for group, line in within.items():
        if line["oracle"]:
            print(f"oracle per clip within {group} ({' '.join(line['arms'])}): "
                  f"{line['oracle'][0]:+.2f} [+-{line['oracle'][1]:.2f}]")
    for cls, value in out["oracle_classes"].items():
        print(f"  {cls:16} oracle {value:+.2f}  " + " ".join(
            f"{arm} {line['classes'].get(cls, float('nan')):+.2f}" for arm, line in table.items()))
    return out


def run(a) -> None:
    started = time.monotonic()
    arms, a.groups = {}, {}
    for spec in a.arm:
        label, _, params = spec.partition("=")
        name, _, group = label.partition(":")
        arms[name] = [p for p in params.split(",") if p]
        if group:
            a.groups[name] = group
    if a.base_arm not in arms:
        raise SystemExit(f"--base-arm {a.base_arm} is not one of the arms")
    check_flat_arms(arms, a.groups)
    a.name = a.name or time.strftime(f"structure-arms-%Y%m%d-%H%M%S-{a.codec}-{a.preset}")
    clips = load_clips(a)
    if a.half is not None:
        clips = half_pool(clips, a.half, a.parts)
    if a.limit:
        clips = half_pool(clips, 0)[:a.limit]
    if a.clips:  # named clips: a diagnosis or a reproduction, never adoption evidence
        wanted = a.clips.split(",")
        clips = [c for c in clips if c["name"] in wanted]
        if len(clips) != len(wanted):
            raise SystemExit(f"--clips: not in the pool: {set(wanted) - {c['name'] for c in clips}}")
    if a.dup:
        clips = duplicated_clips(clips, a.dup, a.dup_classes.split(","), a.dup_per_class,
                                 a.dup_noise)
    run_dir = pool_ab.ROOT / a.name
    if not (run_dir / "jobs.json").exists():
        pool_ab.check_cap(pool_ab.ROOT.parent)
        make_run(a, clips, arms)
    else:
        prepare_resume(run_dir, a.binary)
    (run_dir / pool_ab.OWNER).write_text(f"{os.getpid()}\n")
    encodes = len(json.loads((run_dir / "jobs.json").read_text()))
    print(f"plan: {a.name}: {len(clips)} clips, {len(arms)} arms, {encodes} encodes on this PC "
          f"({a.workers} workers), then the GPU scorer", flush=True)
    encode(run_dir, a.workers)
    print(f"encoded in {(time.monotonic() - started) / 60:.1f} min", flush=True)
    if a.encode_only:  # coded ahead while the scorer is lent; `run` again scores
        (run_dir / pool_ab.OWNER).unlink(missing_ok=True)
        return
    for pair in a.matched:
        check_matched(run_dir, a.codec, a.preset, pair.split(","))
    while a.score_after and localscreen.pid_alive(a.score_after):
        time.sleep(10)  # one scoring pass on the GPU at a time
    while SCORING_HOLD.exists():  # the GPU is lent to another agent's pass
        time.sleep(10)
    pool_ab.score(run_dir)
    out = judge(run_dir)
    if a.history:  # the single-key family is a view of its own
        print("single key (~k600):")
        out["k600"] = judge(run_dir, suffix="~k600")
    out["minutes"] = (time.monotonic() - started) / 60
    if a.json:
        a.json.write_text(json.dumps(out, indent=1, default=float))
    if not out["missing"]:
        shutil.rmtree(run_dir / "series" / localscreen.SERIES / "streams", ignore_errors=True)
        shutil.rmtree(run_dir / "bin", ignore_errors=True)
    (run_dir / pool_ab.OWNER).unlink(missing_ok=True)


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)
    r = sub.add_parser("run")
    r.add_argument("--codec", required=True)
    r.add_argument("--preset", required=True)
    r.add_argument("--binary", type=Path, required=True)
    r.add_argument("--arm", action="append", required=True, help="NAME=a.b=v,c.d=w")
    r.add_argument("--base-arm", required=True)
    r.add_argument("--base-param", action="append", default=[])
    r.add_argument("--half", type=int, help="the stratified part to code (with --parts)")
    r.add_argument("--parts", type=int, default=2, help="--half 0 --parts 4: a quarter pool")
    r.add_argument("--frames", type=int, default=devscreen.SHORT)
    r.add_argument("--limit", type=int, help="first N clips only (a pipe-clean)")
    r.add_argument("--clips", help="NAME,NAME: these pool clips only (diagnosis and "
                                   "reproduction; never adoption evidence)")
    r.add_argument("--mode", choices=("cbr", "qp"), default="cbr",
                   help="qp: the codec's fixed-quantizer points instead of the CBR ladder (an "
                        "arm comparison without rate control's per-picture solve)")
    r.add_argument("--matched", action="append", default=[], metavar="ARM,ARM",
                   help="two arms meant to signal the same quantizer at every picture (--mode "
                        "qp): their stream headers are compared on the first clips at every "
                        "rung before scoring, and the run stops on any difference")
    r.add_argument("--workers", type=int, default=8)
    r.add_argument("--name")
    r.add_argument("--json", type=Path)
    r.add_argument("--fold-map", type=Path, help="{source family: tree set} for {FOLD}")
    r.add_argument("--clip-set", type=Path,
                   help="a clip set's entries instead of the pool (structure_fps_clips.py)")
    r.add_argument("--score-after", type=int, help="score only once this PID has exited")
    r.add_argument("--encode-only", action="store_true",
                   help="code the run and stop (the scorer is lent); `run` again scores it")
    r.add_argument("--dup", type=lambda v: [int(x) for x in v.split(",")],
                   help="held-stream versions: every n-th input a repeat (e.g. 2,4)")
    r.add_argument("--dup-classes", default="static,lowlight,crowd,pan,videocall")
    r.add_argument("--dup-per-class", type=int, default=6)
    r.add_argument("--dup-noise", type=float, default=0.0,
                   help="sensor-noise sigma on each copy (near-repeats), luma levels")
    r.add_argument("--history", type=Path,
                   help="a benchmark history run: its held-out clips and jobs instead of the pool")
    j = sub.add_parser("judge")
    j.add_argument("run_dir", type=Path)
    j.add_argument("--base-arm")
    j.add_argument("--json", type=Path)
    a = p.parse_args()
    if a.command == "run":
        run(a)
    else:
        out = judge(a.run_dir, a.base_arm)
        if a.json:
            a.json.write_text(json.dumps(out, indent=1, default=float))


if __name__ == "__main__":
    main()
