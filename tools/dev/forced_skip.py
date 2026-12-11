#!/usr/bin/env python3
"""The true cost of a skip, by randomised experiment: chosen blocks forced to the codec's skip
(`nanocodec encode --forced-skips`, `crates/nc-encoder/src/forced_skip.rs`) in the whole active dev set's
screen encodes, and the whole stream's change measured as the screens measure it.

    python3 tools/dev/forced_skip.py run --codec h264 --preset veryfast [--masks 8]
        [--density 0.01] [--union-share 0.34] [--seed S] [--name NAME] [--binary BIN]
    python3 tools/dev/forced_skip.py collect RUN --out DATASET_DIR

Why (owner, 2026-12-03): the per-block skip model (`skip_model.py`) predicts the skip test's
CPU (per-clip r 0.82-0.93 against screens) but not its quality (r 0.47 without the dark clip):
a replay over test-off records prices a skip in its own frame, open loop, while a real skip
changes the references of later frames and rate control re-spends the bits it saves. A forced
skip measures all of that at once. Forced at random, sparse and well separated, the forced
blocks' effects add, so a regression of each encode's change onto the forced blocks'
properties gives the marginal cost of a skip as a function of what the encoder can see.

Design, per clip and ladder rung (the screen's CBR jobs, `devscreen.screen_jobs`, 150 frames):

- **Record (build box):** the base job coded with the label dump's static trials
  (`--label-static-trials`): every inter macroblock with what the full path coded (error,
  bits) and the evidence at its skip vector (`fit_gate_static.derive`, `at_candidate`), and
  the skip test's replayed verdict (`skip_model.decide`, form `main`). The dump is reduced
  on the box to each block's properties (`block_features`) and deleted.
- **Eligible:** inter macroblocks with a skip candidate that the base did not code as that
  skip (forcing those changes nothing), coded at the frame quantizer (a finer block is not
  offered the skip: `inter_leaf.rs`).
- **Masks:** `--masks` masks of `--density` of the eligible blocks each. Masks 1 and 2 take
  every stratum (inverse-square-root weights over the strata, so rare ones are covered) and
  are disjoint; the rest each take a random subset of the levels of every stratifying
  property (`STRATA`), so the strata's shares vary between masks and their effects separate
  in the regression. Every mask keeps its blocks apart: no two within one macroblock of each
  other within `SEPARATION_FRAMES` frames (`separated_sample`). On a `--union-share` of the
  clips the union of masks 1 and 2 is coded too: the additivity check (does twice the
  density cost twice?).
- **Arms:** the base; `null` (NULL_BLOCKS near-free blocks forced: the chaotic response of a
  trivial change, the noise floor); `on` (`decision.early_skip=1`, the real test-on change)
  and `onnull` (on, with the null mask: the real change's repeatability); the masks; the
  union. Every encode logs its per-frame squared error and bytes (`--sse-log`, `--rate-log`)
  and every forced arm the blocks applied (`--forced-skips-log`).
- **Encodes:** the build box (`localscreen.py fastloop`, untimed); **scores:** this PC's GPU
  (pool_ab's bounded scorer: waits while a local timed screen runs, disk-capped).
- **collect:** the dataset: per encode the forced blocks' properties and arms, the base's
  histograms of eligible and test-accepted blocks by stratum, the per-frame logs, and per clip
  and arm the screens' BD-J against the base (`devscreen.clip_quality`). The model and its
  validation: `tools/dev/forced_skip_fit.py`.
"""

from __future__ import annotations

import argparse
import dataclasses
import functools
import hashlib
import json
import math
import shutil
import subprocess
import sys
import tempfile
import time
import zlib
from concurrent.futures import FIRST_COMPLETED, ProcessPoolExecutor, wait
from pathlib import Path

import numpy as np

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "eval"))
sys.path.insert(0, str(REPO / "tools" / "bench"))
sys.path.insert(0, str(REPO / "tools" / "dev"))
import devscreen  # noqa: E402
from nceval import devclips  # noqa: E402
import fit_gate  # noqa: E402
import fit_gate_static as static  # noqa: E402
import localscreen  # noqa: E402
import pool_ab  # noqa: E402
import skip_model  # noqa: E402

DATA = Path.home() / "nanocodec-data"
#: The runs: this tool's scratch (swept when finished).
ROOT = DATA / "scratch" / "forced-skip"
#: Macroblock side (the forced unit, `nc_encoder::FORCED_SKIP_LOG2`).
MB = 16
#: Forced blocks within this many frames of each other are kept a macroblock apart.
SEPARATION_FRAMES = 2
#: Blocks of the null arm: near-free ones (within the bounds, passing the Hadamard level).
NULL_BLOCKS = 4
#: A mask's chance of keeping each level of a stratifying property (at least one is kept).
LEVEL_KEEP = 0.6
#: The label dump's static rows without openh264's skip context (unused here, and a Python
#: loop over every row).
RECORD_DECISION = dataclasses.replace(
    fit_gate.DECISIONS["static"], derive=functools.partial(static.derive, context=False))
#: Records made at once on the build box, at most.
RECORD_WORKERS = 24
#: The records' memory on the build box (92 GB, shared with other jobs): each runs while the
#: estimates of those running stay within it. An encode with the label dump peaked at 8.1 GB
#: at 1080p (2.07 Mpx, 150 frames; `time -v`, 2026-12-03), its reduction at 1.0 GB: 24 at
#: once were killed (exit -9).
RECORD_MEMORY_GB = 44.0
RECORD_GB_PER_MEGAPIXEL = 4.0
RECORD_GB_FIXED = 1.2
#: Draws of a mask's level subsets before one holding the mask's count is taken anyway.
SUBSET_TRIES = 20
#: Listings of the box's clip store before an empty one is believed.
STORE_TRIES = 3
#: The real test-on arm's parameter (`decision.early_skip`, the skip test; static_skip.rs).
ON_PARAM = "decision.early_skip=1"
#: The stratifying properties: name and bin edges (a value v falls in bin searchsorted(v)).
#: `ratio`: the worst 4x4 luma SAD at the candidate over the codec's bound; `age`: frames since
#: the block's position was last coded with a residual or intra; `horizon`: frames until the
#: base next codes it so (realised persistence); `hadamard`, `moving`: 0 / 1.
#: `refines`: the temporal-reuse term refines the block in this frame (`leaf/reuse_offset` < 0:
#: it would spend bits on it at the frame's quantizer; owner, 2026-12-03: "fully refined means
#: it would not be chosen to be improved at the current QP anyway").
STRATA = {"ratio": (1.0, 2.0, 4.0, 8.0), "hadamard": (0.5,), "moving": (0.5,),
          "age": (0.5, 3.5, 15.5), "horizon": (1.5, 7.5, 31.5), "refines": (0.5,)}
#: The base's eligible and accepted blocks are counted by these, as a full grid.
HISTOGRAM = ("ratio", "hadamard", "moving", "age", "horizon", "refines")
#: The arms' family suffixes.
ARM_SEP = "~"


def family_of(base_family: str, arm: str) -> str:
    return base_family if arm == "base" else f"{base_family}{ARM_SEP}{arm}"


def safe(job_id: str) -> str:
    return job_id.replace("/", "_").replace("|", "_")


# --- properties ---------------------------------------------------------------------------------

def position_history(rows: dict) -> tuple[np.ndarray, np.ndarray, np.ndarray]:
    """Per row: frames since its position was last coded with a residual or intra (`age`; the
    key frame counts: frames since it), the quantizer then less the quantizer now
    (`refined_dqp`, negative where the reference was coded finer), and frames until the base
    next codes it so (`horizon`, to the record's end if never)."""
    frame = rows["frame"].astype(np.int64)
    cell = (rows["y"].astype(np.int64) // MB) * 4096 + rows["x"].astype(np.int64) // MB
    frames = np.unique(frame)
    cells, at = np.unique(cell, return_inverse=True)
    f_at = np.searchsorted(frames, frame)
    n_f = frames.size
    coded = np.zeros((n_f, cells.size), bool)
    qp = np.full((n_f, cells.size), np.nan)
    coded[f_at, at] = ~rows["no_residual"] | rows["intra"]
    qp[f_at, at] = rows["qp"]
    age = np.zeros((n_f, cells.size))
    last_qp = np.full((n_f, cells.size), np.nan)
    first = frames[0] - 1  # the key frame before the record's first inter frame
    since, qp_then = np.full(cells.size, float(first)), np.full(cells.size, np.nan)
    for f in range(n_f):
        age[f] = frames[f] - since - 1
        last_qp[f] = qp_then
        since = np.where(coded[f], frames[f], since)
        qp_then = np.where(coded[f], qp[f], qp_then)
    until = np.zeros((n_f + 1, cells.size))
    for f in range(n_f - 1, -1, -1):
        until[f] = np.where(coded[f], 0, until[f + 1] + 1)
    horizon = until[np.minimum(f_at + 1, n_f), at]
    dqp = last_qp[f_at, at] - rows["qp"]
    return age[f_at, at], np.nan_to_num(dqp, nan=0.0), horizon


def block_features(rows: dict, preset: str) -> dict[str, np.ndarray]:
    """Each inter macroblock's properties at its skip candidate (`skip_model.candidate_rows`)
    from a base record's derived rows, with what the base coded and the skip test's verdict."""
    rows = {**rows, "clip": np.full(rows["frame"].size, "c", dtype=object),
            "rung": np.zeros(rows["frame"].size, np.int64), "weight": np.ones(rows["frame"].size)}
    age, dqp, horizon = position_history(rows)
    for name, value in (("age", age), ("refined_dqp", dqp), ("horizon", horizon)):
        rows[name] = value
    rows["reuse"] = skip_model.reuse_horizon(rows, "reuse")
    c = skip_model.candidate_rows(rows)
    level = skip_model.decide(c, "main", preset)
    shipped = skip_model.accepted(skip_model.decide(c, "shipped", preset))
    ratios = static.sad_ratios(c)
    out = {
        "frame": c["frame"].astype(np.int16), "mbx": (c["x"] // MB).astype(np.int16),
        "mby": (c["y"] // MB).astype(np.int16), "layer": c["layer"].astype(np.int8),
        "qp": c["qp"].astype(np.int16), "qp_offset": c["qp_offset"].astype(np.int16),
        "skipped": c["skipped"], "intra": c["intra"], "no_residual": c["no_residual"],
        "error": c["error"].astype(np.float32), "bits": c["bits"].astype(np.float32),
        "lambda": c["lambda"].astype(np.float32),
        "cand_error": c["cand_error"].astype(np.float32),
        "ratio": ratios["block"].astype(np.float32), "ratio_cell": ratios["cell"].astype(np.float32),
        "ratio_chroma": ratios["chroma"].astype(np.float32),
        "hadamard": static.frequencies_pass(c, 1.0), "moving": c["skip_moves"],
        "static_block": c["static_block"], "bypassed": c["search"] == static.SEARCH_BYPASSED,
        "agrees": c["skip_agrees"], "age": c["age"].astype(np.float32),
        "reuse_offset": c["reuse_offset"].astype(np.float32),
        "refines": c["reuse_offset"] < 0,
        "refined_dqp": c["refined_dqp"].astype(np.float32),
        "horizon": c["horizon"].astype(np.float32), "reuse": c["reuse"].astype(np.float32),
        "level_main": level.astype(np.int8), "accept_main": skip_model.accepted(level),
        "accept_shipped": shipped,
        "skip_mv_x": c["skip_mv_x"].astype(np.int16), "skip_mv_y": c["skip_mv_y"].astype(np.int16),
    }
    return out


def strata(features: dict) -> dict[str, np.ndarray]:
    """Each row's bin of every stratifying property."""
    return {name: np.searchsorted(np.asarray(edges), features[name].astype(np.float64),
                                  side="left").astype(np.int8)
            for name, edges in STRATA.items()}


def cell_index(bins: dict[str, np.ndarray]) -> np.ndarray:
    """One index per row over the full grid of HISTOGRAM's bins."""
    index = np.zeros(next(iter(bins.values())).size, np.int64)
    for name in HISTOGRAM:
        index = index * (len(STRATA[name]) + 1) + bins[name]
    return index


def histogram_cells() -> int:
    return int(np.prod([len(STRATA[name]) + 1 for name in HISTOGRAM]))


def eligible(features: dict) -> np.ndarray:
    """Blocks a forced skip changes: a candidate the base did not code as that skip (blocks
    the reuse term refines included: a forced skip is coded whatever the block's quantizer)."""
    return ~features["skipped"]


# --- masks --------------------------------------------------------------------------------------

def separated_sample(features: dict, candidates: np.ndarray, weights: np.ndarray, count: int,
                     rng: np.random.Generator, taken: np.ndarray | None = None) -> np.ndarray:
    """Up to `count` of the `candidates` (row indices), drawn without replacement with
    probability proportional to `weights` (Efraimidis-Spirakis keys), none within one
    macroblock of an earlier pick (or of `taken`) within SEPARATION_FRAMES frames."""
    if not candidates.size or count <= 0:
        return np.zeros(0, np.int64)
    frame = features["frame"].astype(np.int64)
    x, y = features["mbx"].astype(np.int64), features["mby"].astype(np.int64)
    f0 = int(frame.min())
    grid = np.zeros((int(frame.max()) - f0 + 1 + 2 * SEPARATION_FRAMES, int(y.max()) + 3,
                     int(x.max()) + 3), bool)

    def occupy(i: int) -> None:
        grid[frame[i] - f0 + SEPARATION_FRAMES, y[i] + 1, x[i] + 1] = True

    for i in (taken if taken is not None else ()):
        occupy(int(i))
    keys = np.log(rng.random(candidates.size)) / np.maximum(weights, 1e-12)
    picked = []
    for i in candidates[np.argsort(-keys)]:
        f = frame[i] - f0 + SEPARATION_FRAMES
        if grid[f - SEPARATION_FRAMES:f + SEPARATION_FRAMES + 1, y[i]:y[i] + 3,
                x[i]:x[i] + 3].any():
            continue
        occupy(int(i))
        picked.append(int(i))
        if len(picked) == count:
            break
    return np.array(sorted(picked), np.int64)


def make_masks(features: dict, masks: int, density: float, seed: int) -> dict[str, np.ndarray]:
    """{arm: forced row indices} of one encode: `null`, `m1`..`m<masks>` and `u12` (m1 and m2
    together). Masks 1 and 2 are disjoint and stratified over every level; each other mask
    keeps a random subset of every property's levels."""
    rng = np.random.default_rng(seed)
    ok = eligible(features)
    candidates = np.flatnonzero(ok)
    count = int(round(density * candidates.size))
    bins = strata(features)
    cells = cell_index(bins)
    frequency = np.bincount(cells[ok], minlength=histogram_cells()).astype(np.float64)
    # Rare cells over-sampled (inverse square root of their frequency), and the owner's
    # question (static or moving candidate x refined now or not) close to balanced (inverse
    # frequency of its four cells).
    question = bins["moving"].astype(np.int64) * 2 + bins["refines"]
    asked = np.bincount(question[ok], minlength=4).astype(np.float64)
    weight = 1.0 / np.sqrt(np.maximum(frequency[cells], 1.0)) \
        / np.sqrt(np.maximum(asked[question], 1.0))
    out: dict[str, np.ndarray] = {}
    near_free = np.flatnonzero(ok & (features["ratio"] <= 1.0) & features["hadamard"])
    out["null"] = separated_sample(features, near_free, np.ones(near_free.size), NULL_BLOCKS,
                                   rng)
    out["m1"] = separated_sample(features, candidates, weight[candidates], count, rng)
    out["m2"] = separated_sample(features, candidates, weight[candidates], count, rng,
                                 taken=out["m1"])
    for k in range(3, masks + 1):
        chosen = np.zeros(0, np.int64)
        for _ in range(SUBSET_TRIES):  # a subset holding at least the mask's count
            keep = np.ones(features["frame"].size, bool)
            for name, edges in STRATA.items():
                levels = rng.random(len(edges) + 1) < LEVEL_KEEP
                if not levels.any():
                    levels[rng.integers(levels.size)] = True
                keep &= levels[bins[name]]
            chosen = np.flatnonzero(ok & keep)
            if chosen.size >= count:
                break
        out[f"m{k}"] = separated_sample(features, chosen, weight[chosen], count, rng)
    out["u12"] = np.union1d(out["m1"], out["m2"])
    return out


def mask_text(features: dict, rows: np.ndarray) -> str:
    """A `--forced-skips` file of `rows`."""
    lines = []
    frame = features["frame"][rows]
    for f in np.unique(frame):
        lines.append(f"frame {int(f)}")
        lines += [f"{int(features['mbx'][i]) * MB} {int(features['mby'][i]) * MB}"
                  for i in rows[frame == f]]
    return "\n".join(lines) + "\n"


def histograms(features: dict) -> dict[str, np.ndarray]:
    """Per stratum cell: eligible blocks, the skip test's new accepts (form `main` over the
    static background's own test) that the base did not code as the skip, and those accepts'
    first-order error and bits change and their persistence-weighted error change."""
    bins = strata(features)
    cells = cell_index(bins)
    ok = eligible(features)
    new = features["accept_main"] & ~features["accept_shipped"] & ~features["skipped"]
    d_error = (features["cand_error"] - features["error"]).astype(np.float64)
    d_bits = (skip_model.SKIP_BITS - features["bits"]).astype(np.float64)
    count = lambda mask, w=None: np.bincount(cells[mask], weights=None if w is None else w[mask],
                                             minlength=histogram_cells())
    return {"hist_eligible": count(ok), "hist_new": count(new),
            "hist_new_skipped": count(features["accept_main"] & ~features["accept_shipped"]
                                      & features["skipped"]),
            "hist_new_derror": count(new, d_error), "hist_new_dbits": count(new, d_bits),
            "hist_new_derror_refresh": count(new, d_error * (1 + features["horizon"]))}


# --- the box's record step ---------------------------------------------------------------------

def dumped(run: Path, job: dict, work: Path, params: list[str], static_trials: bool) -> tuple[
        Path | None, str]:
    """Code `job` (with `params` on top) with the label dump into `work`: the dump's directory
    and the stream's SHA-256, or None and why it failed."""
    clip = run / "stage" / "clips" / f"{job['input']}.yuv.zst"
    yuv = work / "clip.yuv"
    if not yuv.exists():
        # The store holds each clip's first frames only: the whole file is the window.
        with open(yuv, "wb") as raw:
            subprocess.run(["zstd", "-dcq", str(clip.resolve())], stdout=raw, check=True)
    binary = run / "bin" / Path(job["argv"][0]).name
    name = "dump-on" if params else "dump"
    argv = [str(binary), *[a.replace("{INPUT}", str(yuv)).replace(
        "{OUTPUT}", str(work / "out.bin")) for a in job["argv"][1:]]]
    argv = devscreen.with_params(argv, params)
    argv += ["--label-dump", str(work / name), "--label-tables", "frame,leaf"]
    if static_trials:
        argv.append("--label-static-trials")
    done = subprocess.run(argv, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
    if done.returncode:
        return None, f"FAILED (exit {done.returncode}): {done.stderr[-300:]}"
    return work / name, hashlib.sha256((work / "out.bin").read_bytes()).hexdigest()


def base_features(dump: Path, preset: str) -> dict:
    """The block properties of a base dump (`block_features`)."""
    rows = fit_gate.load_rows(dump, RECORD_DECISION)
    leaf = dump / "leaf"
    present = np.load(leaf / "has_static_trial.npy").astype(bool)
    rows["reuse_offset"] = np.load(leaf / "reuse_offset.npy")[present]
    return block_features(rows, preset)


def record_job(run: Path, job: dict, masks: int, density: float, seed: int,
               union: bool) -> str:
    """One base job coded with the label dump: its properties, histograms and masks."""
    key = safe(job["id"])
    target = run / "features" / f"{key}.npz"
    if target.exists():
        return f"{key}: kept"
    # On the run's disk, not the box's shared tmpfs: a 1080p clip and its dump are about 1 GB
    # (46 at once filled /tmp and every record failed, 2026-12-03).
    with tempfile.TemporaryDirectory(prefix="record-", dir=run) as scratch:
        dump, stream_sha = dumped(run, job, Path(scratch), [], True)
        if dump is None:
            return f"{key}: {stream_sha}"
        features = base_features(dump, job["preset"])
    chosen = make_masks(features, masks, density, seed ^ zlib.crc32(key.encode()))
    if not union:
        chosen.pop("u12")
    (run / "masks").mkdir(exist_ok=True)
    for arm, rows_ in chosen.items():
        (run / "masks" / f"{key}.{arm}.txt").write_text(mask_text(features, rows_))
    forced = np.unique(np.concatenate(list(chosen.values())))
    arms = sorted(chosen)
    member = np.stack([np.isin(forced, chosen[a]) for a in arms], axis=1)
    np.savez_compressed(
        target, **{f"forced_{k}": v[forced] for k, v in features.items()},
        forced_arms=member, arms=np.array(arms), **histograms(features),
        blocks=features["frame"].size, eligible=int(eligible(features).sum()),
        base_stream_sha256=stream_sha, clip=job["input"], rung=job["rung"],
        preset=job["preset"], width=job["w"], height=job["h"], frames=job["frames"])
    return f"{key}: {forced.size} forced rows over {len(arms)} arms"


def block_keys(frame: np.ndarray, mbx: np.ndarray, mby: np.ndarray) -> np.ndarray:
    return frame.astype(np.int64) * 1_000_000 + mby.astype(np.int64) * 1000 + mbx


def accepts_job(run: Path, job: dict) -> str:
    """The skip test's real accepts: the base job and its test-on twin coded with the label
    dump, joined by position; per stratum cell, the blocks the on encode coded as the test's
    skip that the base coded otherwise (`hist_real_*`), priced with the base's properties."""
    key = safe(job["id"])
    target = run / "accepts" / f"{key}.npz"
    if target.exists():
        return f"{key}: kept"
    with tempfile.TemporaryDirectory(prefix="accepts-", dir=run) as scratch:
        work = Path(scratch)
        dump, why = dumped(run, job, work, [], True)
        if dump is None:
            return f"{key}: base {why}"
        features = base_features(dump, job["preset"])
        shutil.rmtree(dump)
        on, why = dumped(run, job, work, [ON_PARAM], False)
        if on is None:
            return f"{key}: on {why}"
        leaf = {c: np.load(on / "leaf" / f"{c}.npy") for c in ("frame", "x", "y", "mode")}
    coded_skip = leaf["mode"] == static.MODE_STATIC
    on_keys = block_keys(leaf["frame"][coded_skip], leaf["x"][coded_skip] // MB,
                         leaf["y"][coded_skip] // MB)
    base_keys = block_keys(features["frame"], features["mbx"], features["mby"])
    taken = np.isin(base_keys, on_keys)
    new = taken & ~features["skipped"]
    cells = cell_index(strata(features))
    d_error = (features["cand_error"] - features["error"]).astype(np.float64)
    count = lambda mask, w=None: np.bincount(cells[mask], weights=None if w is None else w[mask],
                                             minlength=histogram_cells())
    (run / "accepts").mkdir(exist_ok=True)
    np.savez_compressed(target, hist_real_new=count(new),
                        hist_real_new_derror=count(new, d_error),
                        hist_real_skipped=count(taken & features["skipped"]),
                        on_static=int(coded_skip.sum()), matched=int(taken.sum()))
    return f"{key}: {int(new.sum())} real new accepts"


def record_one(run: Path, plan: dict, union_clips: set[str], job: dict) -> str:
    """`record_job` of one base job under the run's plan (a picklable call for a worker)."""
    return record_job(run, job, plan["masks"], plan["density"], plan["seed"],
                      job["input"] in union_clips)


def box_accepts(a) -> None:
    """On the build box: every base job's real accepts (`accepts_job`)."""
    jobs = json.loads((a.run / "base-jobs.json").read_text())
    failed = within_memory(jobs, functools.partial(accepts_job, a.run), a.workers)
    print(f"{len(failed)} failed", flush=True)


def accepts(a) -> None:
    """The real accepts of a run's base jobs, on the build box: a small run directory (the
    base jobs, the binary, the clips' links) beside the run, sent, coded, fetched."""
    source = ROOT / a.name
    run = ROOT / f"{a.name}-accepts"
    if not (run / "base-jobs.json").exists():
        (run / "stage").mkdir(parents=True)
        for name in ("base-jobs.json", "plan.json"):
            shutil.copy2(source / name, run / name)
        shutil.copytree(source / "bin", run / "bin")
        shutil.copytree(source / "stage" / "clips", run / "stage" / "clips", symlinks=True)
    relative = run.relative_to(Path.home())
    store = pool_ab.BOX_STORE.format(frames=a.frames)
    rebase = ("import os,sys; p,s=sys.argv[1],sys.argv[2]; c=p+'/stage/clips'; "
              "[(os.remove(c+'/'+n), os.symlink(s+'/'+n, c+'/'+n)) for n in os.listdir(c)]")
    script = (f"set -e; R=$HOME/{relative}; S=$HOME/{store}; python3 -c \"{rebase}\" $R $S; "
              f"python3 tools/dev/forced_skip.py box-accepts $R --workers {pool_ab.BOX_WORKERS}")
    command = [str(pool_ab.REMOTE), "run", "--expect-minutes", str(a.expect_minutes),
               "--data", str(run), "--fetch", f"~/{relative}/accepts",
               "--", "bash", "-c", script]
    if subprocess.run(command, cwd=REPO).returncode:
        raise SystemExit("the box's job failed")


def arm_jobs(run: Path, base_jobs: list[dict], arms: dict[str, list[str]]) -> list[dict]:
    """Every arm's jobs: the base job's argv with the arm's options and the per-frame logs."""
    jobs = []
    for job in base_jobs:
        key = safe(job["id"])
        for arm, extra in arms.items():
            if arm.startswith(("m", "u", "null")) and not (run / "masks" / f"{key}.{arm}.txt"
                                                         ).exists():
                continue
            family = family_of(job["family"], arm)
            job_id = job["id"].replace(job["family"], family, 1)
            name = safe(job_id)
            argv = [*job["argv"], *extra,
                    "--sse-log", f"{{RUN}}/logs/{name}.sse.csv", "--sse-reference", "{INPUT}",
                    "--rate-log", f"{{RUN}}/logs/{name}.rate.csv"]
            forced = {"null": "null", "onnull": "null"}.get(arm, arm)
            if arm not in ("base", "on"):
                argv += ["--forced-skips", f"{{RUN}}/masks/{key}.{forced}.txt",
                         "--forced-skips-log", f"{{RUN}}/logs/{name}.forced.csv"]
            jobs.append({**job, "id": job_id, "family": family, "argv": argv, "arm": arm})
    return jobs


def within_memory(jobs: list[dict], call, workers: int) -> list[str]:
    """`call(job)` of every job in worker processes, each started while the running ones'
    estimated memory stays within RECORD_MEMORY_GB (largest first); the failures' lines."""
    workers = min(workers, RECORD_WORKERS)
    print(f"{len(jobs)} label-dump jobs, up to {workers} at once within "
          f"{RECORD_MEMORY_GB:g} GB", flush=True)
    failed = []
    memory = lambda job: RECORD_GB_FIXED + RECORD_GB_PER_MEGAPIXEL * job["w"] * job["h"] / 1e6
    waiting = sorted(jobs, key=memory, reverse=True)
    running: dict = {}
    finished = 0
    with ProcessPoolExecutor(workers) as pool:
        while waiting or running:
            while waiting and len(running) < workers and (
                    not running or sum(running.values()) + memory(waiting[0]) <= RECORD_MEMORY_GB):
                job = waiting.pop(0)
                running[pool.submit(call, job)] = memory(job)
            done, _ = wait(running, return_when=FIRST_COMPLETED)
            for future in done:
                running.pop(future)
                line = future.result()
                finished += 1
                if "FAILED" in line:
                    failed.append(line)
                if finished % 50 == 0 or "FAILED" in line:
                    print(f"{finished}/{len(jobs)} {line}", flush=True)
    return failed


def box(a) -> None:
    """On the build box: record every base job, then write every arm's jobs."""
    run = a.run
    plan = json.loads((run / "plan.json").read_text())
    base_jobs = json.loads((run / "base-jobs.json").read_text())
    (run / "features").mkdir(exist_ok=True)
    (run / "logs").mkdir(exist_ok=True)
    union_clips = set(plan["union_clips"])
    call = functools.partial(record_one, run, plan, union_clips)
    failed = within_memory(base_jobs, call, a.workers)
    if failed:
        print(f"{len(failed)} records failed; their clips have no forced arms", flush=True)
    arms = {"base": [], "null": [], "on": ["--param", ON_PARAM],
            "onnull": ["--param", ON_PARAM],
            **{f"m{k}": [] for k in range(1, plan["masks"] + 1)}, "u12": []}
    jobs = arm_jobs(run, base_jobs, arms)
    for job in jobs:
        job["argv"] = [arg.replace("{RUN}", str(run)) for arg in job["argv"]]
    (run / "jobs.json").write_text(json.dumps(jobs, indent=0) + "\n")
    print(f"{len(jobs)} encodes planned", flush=True)


# --- the run ----------------------------------------------------------------------------------

def prepare(a) -> Path:
    """The run directory: the base jobs, the binary, the clips (links), the plan."""
    run = ROOT / a.name
    if (run / "plan.json").exists():
        return run
    clips = pool_ab.pool_clips(a.frames)
    if a.clips:  # a pipe-clean run: diagnosis only, never evidence
        print(devclips.DIAGNOSTIC_BANNER, flush=True)
        clips = [c for c in clips if c["name"] in a.clips.split(",")]
    missing = [c for c in clips if not (fit_gate.DEV_CLIPS / f"{c['name']}.yuv.zst").exists()]
    if missing:
        devscreen.make_clips(missing)
    (run / "stage" / "clips").mkdir(parents=True)
    (run / "series" / localscreen.SERIES).mkdir(parents=True)
    (run / "bin").mkdir()
    name = f"nanocodec-{devscreen.fleet.sha256(a.binary)[:12]}"
    shutil.copy2(a.binary, run / "bin" / name)
    base_family = f"nanocodec-{a.codec}@{a.preset}"
    jobs = [{**job, "id": f"{a.name}/{job['id']}", "preset": a.preset,
             "argv": devscreen.with_params([f"{{BIN}}/{name}", *job["argv"][1:]],
                                           a.base_param),
             "binary_source": str(run / "bin" / name),
             "binary_sha256": devscreen.fleet.sha256(run / "bin" / name)}
            for job in devscreen.screen_jobs(a.codec, a.preset, [], [], clips)
            if job["family"] == base_family]
    (run / "base-jobs.json").write_text(json.dumps(jobs, indent=0) + "\n")
    for clip in clips:
        file = f"{clip['name']}.yuv.zst"
        (run / "stage" / "clips" / file).symlink_to(fit_gate.DEV_CLIPS / file)
    rng = np.random.default_rng(a.seed)
    union = sorted(c["name"] for c in clips if rng.random() < a.union_share)
    (run / "plan.json").write_text(json.dumps({
        "codec": a.codec, "preset": a.preset, "masks": a.masks, "density": a.density,
        "seed": a.seed, "frames": a.frames, "union_clips": union, "binary": str(a.binary),
        "clips": len(clips), "base_params": a.base_param}, indent=1) + "\n")
    return run


def box_script(run: Path, frames: int, workers: int) -> str:
    """The box's job: the run's binary and clips made the box's own, the records and masks,
    then every encode."""
    relative = run.relative_to(Path.home())
    store = pool_ab.BOX_STORE.format(frames=frames)
    rebase = ("import json,os,sys; p,s=sys.argv[1],sys.argv[2]; "
              "j=json.load(open(p+'/base-jobs.json')); "
              "[x.update(binary_source=p+'/bin/'+os.path.basename(x['binary_source'])) "
              "for x in j]; json.dump(j, open(p+'/base-jobs.json','w')); c=p+'/stage/clips'; "
              "[(os.remove(c+'/'+n), os.symlink(s+'/'+n, c+'/'+n)) for n in os.listdir(c)]")
    return (f"set -e; R=$HOME/{relative}; S=$HOME/{store}; "
            f"python3 -c \"{rebase}\" $R $S; "
            f"python3 tools/dev/forced_skip.py box $R --workers {workers}; "
            f"NC_MIN_FREE_GIB={pool_ab.BOX_MIN_FREE_GIB} python3 tools/bench/localscreen.py "
            f"fastloop $R --workers {workers} --no-count")


def run(a) -> None:
    started = time.monotonic()
    a.name = a.name or time.strftime(f"%Y%m%d-%H%M%S-{a.codec}-{a.preset}")
    run_dir = prepare(a)
    plan = json.loads((run_dir / "plan.json").read_text())
    base_jobs = json.loads((run_dir / "base-jobs.json").read_text())
    union = len(plan["union_clips"])
    per_clip_rungs = len(base_jobs)
    encodes = per_clip_rungs * (4 + plan["masks"]) + union * per_clip_rungs // plan["clips"]
    print(f"plan: {plan['clips']} clips, {per_clip_rungs} base jobs recorded with the label dump, "
          f"about {encodes} encodes on the build box, scored on this PC's GPU", flush=True)
    if not (run_dir / "series" / localscreen.SERIES / "encodes.jsonl").exists():
        relative = run_dir.relative_to(Path.home())
        have: set[str] = set()
        for _ in range(STORE_TRIES):  # an empty answer is a refused or failed listing
            have = pool_ab.box_store_has(a.frames)
            if have:
                break
        lacking = [c for c in json.loads((run_dir / "base-jobs.json").read_text())
                   if f"{c['input']}.yuv.zst" not in have]
        if lacking:
            raise SystemExit(f"the box's store lacks {len(lacking)} clips: run pool_ab once")
        command = [str(pool_ab.REMOTE), "run", "--expect-minutes", str(a.expect_minutes),
                   "--data", str(run_dir), "--fetch", f"~/{relative}/series",
                   "--fetch", f"~/{relative}/features", "--fetch", f"~/{relative}/logs",
                   "--fetch", f"~/{relative}/jobs.json",
                   "--", "bash", "-c", box_script(run_dir, a.frames, pool_ab.BOX_WORKERS)]
        if subprocess.run(command, cwd=REPO).returncode:
            raise SystemExit("the box's job failed")
    pool_ab.score(run_dir)
    print(f"{(time.monotonic() - started) / 60:.1f} min", flush=True)


# --- collect --------------------------------------------------------------------------------

def read_log(path: Path) -> np.ndarray | None:
    if not path.exists():
        return None
    return np.loadtxt(path, delimiter=",", skiprows=1, ndmin=2)


def frame_logs(run: Path, job: dict) -> tuple[np.ndarray, np.ndarray]:
    """Per shown frame its squared error per plane, and per coded frame its bytes."""
    name = safe(job["id"])
    sse = read_log(run / "logs" / f"{name}.sse.csv")
    with open(run / "logs" / f"{name}.rate.csv") as log:
        header = log.readline().strip().split(",")
        rate = [line.strip().split(",") for line in log if line.strip()]
    frame = [float(r[header.index("frame")]) for r in rate] if "frame" in header else \
        list(range(len(rate)))
    bytes_ = [float(r[header.index("bytes")]) for r in rate]
    return sse[:, 1:4].astype(np.float64), np.array([frame, bytes_]).T


def padded(arrays: list[np.ndarray]) -> np.ndarray:
    """The arms' per-frame logs as one array, NaN past an arm's last row (arms code different
    numbers of frames where held frames are not coded)."""
    if not arrays:
        return np.zeros(0)
    rows = max(x.shape[0] for x in arrays)
    out = np.full((len(arrays), rows, arrays[0].shape[1]), np.nan)
    for i, x in enumerate(arrays):
        out[i, :x.shape[0]] = x
    return out


def collect(a) -> None:
    """The dataset of a run: per encode `encodes/<clip>-<rung>.npz` (forced rows, arms, the
    applied flags, the base's histograms, every arm's per-frame logs) and `quality.json` (per
    clip and arm, BD-J % against the base, and the on arm against the null one)."""
    run, out = a.run, a.out
    jobs = json.loads((run / "jobs.json").read_text())
    plan = json.loads((run / "plan.json").read_text())
    (out / "encodes").mkdir(parents=True, exist_ok=True)
    base_family = f"nanocodec-{plan['codec']}@{plan['preset']}"
    by_base: dict[str, dict[str, dict]] = {}
    for job in jobs:
        base_id = job["id"].replace(job["family"], base_family, 1)
        by_base.setdefault(base_id, {})[job["arm"]] = job
    for base_id, arms in by_base.items():
        key = safe(base_id)
        features_path = run / "features" / f"{key}.npz"
        if not features_path.exists():
            continue
        with np.load(features_path, allow_pickle=False) as z:
            data = {k: z[k] for k in z.files}
        clip, rung = str(data["clip"]), int(data["rung"])
        names = sorted(arms)
        sse, rate, applied = {}, {}, {}
        forced_rows = np.stack([data["forced_frame"], data["forced_mbx"], data["forced_mby"]],
                               axis=1).astype(np.int64)
        for arm in names:
            try:
                s, r = frame_logs(run, arms[arm])
            except (OSError, IndexError, ValueError):
                continue  # a failed encode: no logs, or empty ones
            if not s.size or not r.size:
                continue
            sse[arm], rate[arm] = s, r
            log = read_log(run / "logs" / f"{safe(arms[arm]['id'])}.forced.csv")
            if log is not None:
                done = {(int(f), int(x) // MB, int(y) // MB) for f, x, y, *_ in log}
                applied[arm] = np.array([tuple(r) in done for r in forced_rows], bool)
        real = run.parent / f"{run.name}-accepts" / "accepts" / f"{key}.npz"
        if real.exists():
            with np.load(real) as z:
                data.update({k: z[k] for k in z.files})
        np.savez_compressed(
            out / "encodes" / f"{plan['codec']}-{plan['preset']}-{clip}-{rung}.npz", **data,
            log_arms=np.array(sorted(sse)),
            frame_sse=padded([sse[k] for k in sorted(sse)]),
            frame_bytes=padded([rate[k] for k in sorted(rate)]),
            applied_arms=np.array(sorted(applied)),
            applied=np.stack([applied[k] for k in sorted(applied)], axis=1) if applied
            else np.zeros(0))
    quality = judge(run, plan)
    (out / f"quality-{plan['codec']}-{plan['preset']}.json").write_text(
        json.dumps(quality, indent=1, default=float) + "\n")
    shutil.copy2(run / "plan.json", out / f"plan-{plan['codec']}-{plan['preset']}.json")
    print(f"collected {len(by_base)} encodes into {out}")


def judge(run: Path, plan: dict) -> dict:
    """{arm: {clip: BD-J % against the base}}, and `on~null` (onnull against null)."""
    points = devscreen.load_points(run)
    base = f"nanocodec-{plan['codec']}@{plan['preset']}"
    families = sorted({p["family"] for p in points.values()} - {base})
    out: dict[str, dict] = {}
    pairs = [(f.split(ARM_SEP, 1)[1], base, f) for f in families]
    pairs.append(("on~null", family_of(base, "null"), family_of(base, "onnull")))
    for arm, b, c in pairs:
        quality, _ = devscreen.clip_quality(points, b, c)
        out[arm] = {clip: devscreen.pct(v) for clip, v in quality.items() if isinstance(v, float)}
        values = list(out[arm].values())
        print(f"{arm:8} {len(values):3} clips: mean dJ {np.mean(values) if values else math.nan:+.3f} %")
    return out


def main(argv: list[str] | None = None) -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)
    r = sub.add_parser("run", help="record, force, code and score over the whole pool")
    r.add_argument("--codec", required=True)
    r.add_argument("--preset", required=True)
    r.add_argument("--masks", type=int, default=8)
    r.add_argument("--density", type=float, default=0.01)
    r.add_argument("--union-share", type=float, default=0.34)
    r.add_argument("--seed", type=int, default=20261203)
    r.add_argument("--frames", type=int, default=devscreen.SHORT)
    r.add_argument("--binary", type=Path, default=pool_ab.GATE_BUILD)
    r.add_argument("--base-param", action="append", default=[],
                   help="on every arm (e.g. persist.reuse=1 where a rung ships it off)")
    r.add_argument("--clips", help="named clips only: a pipe-clean run (DIAGNOSTIC)")
    r.add_argument("--name")
    r.add_argument("--expect-minutes", type=int, default=14)
    b = sub.add_parser("box", help="(on the build box) record the base jobs, write the arms")
    b.add_argument("run", type=Path)
    b.add_argument("--workers", type=int, default=pool_ab.BOX_WORKERS)
    ac = sub.add_parser("accepts", help="the skip test's real accepts of a run's base jobs")
    ac.add_argument("--name", required=True)
    ac.add_argument("--frames", type=int, default=devscreen.SHORT)
    ac.add_argument("--expect-minutes", type=int, default=30)
    ba = sub.add_parser("box-accepts", help="(on the build box) the real accepts")
    ba.add_argument("run", type=Path)
    ba.add_argument("--workers", type=int, default=pool_ab.BOX_WORKERS)
    c = sub.add_parser("collect", help="reduce a scored run into the dataset")
    c.add_argument("run", type=Path)
    c.add_argument("--out", type=Path, required=True)
    a = p.parse_args(argv)
    {"run": run, "box": box, "collect": collect, "accepts": accepts,
     "box-accepts": box_accepts}[a.command](a)


if __name__ == "__main__":
    main()
