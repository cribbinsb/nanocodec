#!/usr/bin/env python3
"""Stream identity of the default rate controller over what the preset list does not
exercise: the regression check of rate-control refactors since the legacy controller
was deleted (2026-12-07; it replaces `rc_port_parity.py`, which compared the legacy
controller with its port).

    python3 tools/dev/rc_feature_identity.py BINARY [--against OLD_BINARY]
        [--old-param NAME=VALUE ...] [--record] [--codecs h264,av1] [--features base,strict]
        [--frames 60] [--jobs 8] [--clip-dir DIR]

`tools/dev/preset_identity.py` covers every shipped preset on three clips at two CBR
points and fixed QP; the controller's other entry points are not in it. Each feature
here is one CBR encode of the codec's default preset with one option added. Without
`--against`, every stream's SHA-256 is compared with the one stored in
`tools/dev/rc_feature_identity.json` for its codec, feature and `--frames` (`--record`
writes the file instead: only for a commit that changes these streams on purpose, which
says so). With `--against OLD_BINARY`, each stream is compared with OLD_BINARY's coding of
the same arguments (`--old-param` adds parameters to OLD_BINARY's side only, e.g.
`rate.controller=4` for a build from before 2026-12-07, whose default was the legacy
controller).

Features: `base` (CBR alone), `strict` (--strict-buffer), `drop` (--frame-drop with
a capped --max-qp and a small buffer, so most inputs are dropped), `drop_l2`
(--frame-drop on --temporal-layers 2 with a cap four QP finer: marginal drops, where
the protected base picture after a top one counts), `drop_repeat` (the `hold` source
coded with repeat frames, `hold.code_skip=1`, under drop_l2's cap and buffer, flat:
coded repeats dropped under pressure), `qp_step` (--max-qp-step 1), `rate_change` (two
mid-stream --rate-change steps, down then up), `refresh` (--intra-refresh, not VP9 or
AV2), `ltr_key` (--ltr-interval with a --keyframe request), `key_near` (a key requested
five inputs before a scheduled one, period 60: run with --frames 90 to reach the
pictures after it), `hold` (a repeat source: every input frame shown three times, so
frame hold holds them), `layers2` / `layers3` (--temporal-layers 2 / 3), `timestamps`
(uneven capture times, --timestamps), `loss` (loss-aware CBR, `rate.loss_aware=1` with a
10 % loss-rate hint, under receiver reports: a --keyframe request whose key
--simulate-loss loses), `refresh_toggle` (intra refresh turned on with the first key's
loan outstanding, then off: --intra-refresh-change; not VP9 or AV2), `replay` (forced
quantizers: the binary's own stream recorded with --rate-log, its logged quantizers and
levels replayed through --qp-replay, as the retired RC oracle's `replay` variant wrote
them; key period 30, so a periodic key is forced too; key AQ on where the preset leaves
it off: REPLAY_KEY_AQ), `resize` (the stream resized to half its size halfway:
--resize, a key at the new size; the source's second half subsampled to it), `rotate`
(`resize` to the transposed size, HEIGHT x WIDTH: the same area, so a controller that
compared areas alone would carry the old picture's state on; the source's second half
transposed to it),
`key_offsets` (the key-allocation oracle's map, --key-offsets, on the first key: left
half KEY_MAP_OFFSETS[0], right half KEY_MAP_OFFSETS[1]), `still_camera` /
`still_camera_static` (--still-camera: the noise skip and the skip-aware budget, on the
crowd and on STATIC_CLIP).

Spatial features (AV1 and VP9 only, `--scalability`): `l2t1`, `l2t3`, `l3t1`, `l3t3`,
`l2t1_key` (K-SVC), `l2_fast` / `l3_fast` (the fast rung's spatial preset files),
`l2_strict` / `l3t3_strict` (--strict-buffer, 300 ms), `l2_cut` (a rate cut by half),
`l2_strict_cut` (both), `l2_key` (a requested key), `l2_loss` / `l3_loss` (S1 of a unit
lost: a full-SVC repair, cascading to S2 on L3), `l2_drop` / `l3_drop` (--frame-drop at a
starved rate), `l2_hold` (the `hold` repeat source), `l2_decimated`
(`spatial.enhancement_interval=2`), `l2_resize` (`resize` on L2T1), `l2_rotate`
(`rotate` on L2T1).

For each stream it prints whether it is identical and, against a binary, the first
picture whose size or MD5 differs (`--layer-md5`, in coding order). Exit status 0 when
every stream ran and is identical (or was recorded), 1 when any differs, is missing from
the record or failed to encode, 2 (with the reason) for an unknown codec or feature.
Runs locally: about 1 (2 with --against) x features x codecs encodes of `--frames`
720p frames.
"""

from __future__ import annotations

import argparse
import csv
import hashlib
import json
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "eval"))
from nceval import tempdirs  # noqa: E402
from nceval.ratelog import read_log  # noqa: E402

#: The stored stream hashes (`--record`).
RECORD = Path(__file__).with_name("rc_feature_identity.json")

CLIP_DIR = Path.home() / "nanocodec-data/clips/main"
#: A moving crowd: every rate feature acts on it.
CLIP = "crowd_mot17_09"
#: A still camera's scene, for `still_camera_static`.
STATIC_CLIP = "static_otw_homes390"
WIDTH, HEIGHT, FPS = 1280, 720, 30
CODECS = ("h264", "hevc", "vvc", "av1", "vp9", "av2")
#: The CBR point every feature starts from: kbps, buffer ms, key period.
KBPS, BUFFER_MS, KEY_PERIOD = 600, 1000, 300
#: `drop`'s quantizer cap per codec (native scale: QP, or the AV1/VP9/AV2 index):
#: a cap the rate cannot be met under, so the controller drops (H.264 at 36: 35 of 60
#: crowd inputs dropped).
DROP_MAX_QP = {"h264": 36, "hevc": 36, "vvc": 36, "av1": 140, "vp9": 140, "av2": 140}
#: `drop`'s buffer, ms.
DROP_BUFFER_MS = 300
#: `drop_l2`'s cap: four QP (16 index steps) finer than DROP_MAX_QP, so drops are
#: marginal and the protected base picture after a top one decides some of them.
MARGINAL_DROP_MAX_QP = {"h264": 40, "hevc": 40, "vvc": 40, "av1": 156, "vp9": 156, "av2": 156}
#: `drop_l2`'s buffer, ms.
MARGINAL_DROP_BUFFER_MS = 500
#: `key_near`'s key period and its requested key, five inputs before the
#: scheduled one: the request restarts the schedule, so the key's horizon is
#: a whole period, not the five left to the key it interrupts (AV1 crowd, 90
#: frames: the propagation term's pre-key window reads it).
NEAR_KEY_PERIOD, NEAR_KEY_REQUEST = 60, 55
#: Codecs without intra refresh (`--intra-refresh`, `--intra-refresh-change`).
NO_REFRESH = ("vp9", "av2")
#: The features that code intra refresh.
REFRESH_FEATURES = ("refresh", "refresh_toggle")
#: Input frames shown per source frame for `hold`: a repeat source.
HOLD_REPEATS = 3
#: `replay`'s key period: a periodic key inside the window, so key AQ acts.
REPLAY_KEY_PERIOD = 30
#: `replay`: key AQ on where the default preset leaves it off (HEVC sets 4 itself), so
#: HEVC and VVC code base-MC and key AQ, AV1 steering and propagation.
REPLAY_KEY_AQ = {"vvc": ("--param", "rate.key_aq_qp=4")}
#: Codecs with spatial layers, and the features that code them.
SPATIAL_CODECS = ("av1", "vp9")
#: A spatial stream's rates, kbps: two layers, three, and a starved one (`*_drop`:
#: units are dropped there, on L3 the top layer alone on some).
L2_KBPS, L3_KBPS, L2_DROP_KBPS, L3_DROP_KBPS = 600, 900, 30, 50
#: Capture intervals cycled for `timestamps`, ms: uneven, about 30 fps on average.
TIMESTAMP_STEPS_MS = (33, 25, 41, 34)
#: `key_offsets`' map, QP units: the first key's left half and right half.
KEY_MAP_OFFSETS = (-4, 2)
#: The key-offset map's cell, luma samples (`--key-offsets`: 8x8 cells).
KEY_MAP_CELL = 8


@dataclass(frozen=True)
class Feature:
    name: str
    args: tuple[str, ...]
    #: The buffer, ms (the CLI takes the first --buffer-ms given).
    buffer_ms: int = BUFFER_MS
    #: The key period, frames.
    key_period: int = KEY_PERIOD
    #: The target, kbps.
    kbps: int = KBPS
    #: Whether the feature codes spatial layers (SPATIAL_CODECS only).
    spatial: bool = False
    #: The clip coded, in --clip-dir.
    clip: str = CLIP


def features(frames: int) -> list[Feature]:
    third = max(1, frames // 3)
    return [
        Feature("base", ()),
        Feature("strict", ("--strict-buffer",)),
        Feature("drop", ("--frame-drop",), DROP_BUFFER_MS),
        Feature("drop_l2", ("--frame-drop", "--temporal-layers", "2"), MARGINAL_DROP_BUFFER_MS),
        Feature("drop_repeat", ("--frame-drop", "--param", "hold.code_skip=1"),
                MARGINAL_DROP_BUFFER_MS),
        Feature("qp_step", ("--max-qp-step", "1")),
        Feature("rate_change", ("--rate-change", f"{third}:250",
                                "--rate-change", f"{2 * third}:1200")),
        Feature("refresh", ("--intra-refresh", str(third))),
        Feature("ltr_key", ("--ltr-interval", "10", "--keyframe", str(third + 3))),
        Feature("hold", ()),
        Feature("key_near", ("--keyframe", str(NEAR_KEY_REQUEST)), key_period=NEAR_KEY_PERIOD),
        Feature("layers2", ("--temporal-layers", "2")),
        Feature("layers3", ("--temporal-layers", "3")),
        Feature("timestamps", ()),
        Feature("loss", ("--keyframe", str(third), "--simulate-loss", str(third),
                         "--param", "rate.loss_aware=1", "--param", "rate.loss_rate=0.1")),
        Feature("key_offsets", ()),
        Feature("still_camera", ("--still-camera",)),
        Feature("still_camera_static", ("--still-camera",), clip=STATIC_CLIP),
        Feature("refresh_toggle", ("--intra-refresh-change", f"{max(1, third // 2)}:{third}",
                                   "--intra-refresh-change", f"{2 * third}:0")),
        Feature("replay", (), key_period=REPLAY_KEY_PERIOD),
        Feature("resize", resize_args(frames)),
        Feature("rotate", rotate_args(frames)),
        *spatial_features(frames),
    ]


def spatial_features(frames: int) -> list[Feature]:
    """The spatial features (module doc)."""
    half = max(1, frames // 2)
    l2, l3 = ("--scalability", "L2T1"), ("--scalability", "L3T1")
    def l2_feature(name, args=(), **kw):
        return Feature(name, (*l2, *args), kbps=kw.pop("kbps", L2_KBPS), spatial=True, **kw)
    def l3_feature(name, args=(), **kw):
        return Feature(name, (*l3, *args), kbps=kw.pop("kbps", L3_KBPS), spatial=True, **kw)
    strict = ("--strict-buffer",)
    return [
        l2_feature("l2t1"),
        Feature("l2t3", ("--scalability", "L2T3"), kbps=L2_KBPS, spatial=True),
        l3_feature("l3t1"),
        Feature("l3t3", ("--scalability", "L3T3"), kbps=L3_KBPS, spatial=True),
        Feature("l2t1_key", ("--scalability", "L2T1_KEY"), kbps=L2_KBPS, spatial=True),
        l2_feature("l2_fast", ("--preset", "fast")),
        l3_feature("l3_fast", ("--preset", "fast")),
        l2_feature("l2_strict", strict, buffer_ms=DROP_BUFFER_MS),
        Feature("l3t3_strict", ("--scalability", "L3T3", *strict), DROP_BUFFER_MS,
                kbps=L3_KBPS, spatial=True),
        l2_feature("l2_cut", ("--rate-change", f"{half}:{L2_KBPS // 2}")),
        l2_feature("l2_strict_cut", (*strict, "--rate-change", f"{half}:{L2_KBPS // 2}"),
                   buffer_ms=DROP_BUFFER_MS),
        l2_feature("l2_key", ("--keyframe", str(half - 5))),
        l2_feature("l2_loss", ("--simulate-loss", f"{half - 10}:1")),
        l3_feature("l3_loss", ("--simulate-loss", f"{half - 10}:1")),
        l2_feature("l2_drop", ("--frame-drop",), buffer_ms=DROP_BUFFER_MS, kbps=L2_DROP_KBPS),
        l3_feature("l3_drop", ("--frame-drop",), buffer_ms=DROP_BUFFER_MS, kbps=L3_DROP_KBPS),
        l2_feature("l2_hold"),
        l2_feature("l2_decimated", ("--param", "spatial.enhancement_interval=2")),
        l2_feature("l2_resize", resize_args(frames)),
        l2_feature("l2_rotate", rotate_args(frames)),
    ]


def resize_args(frames: int) -> tuple[str, ...]:
    """`--resize` to half the size halfway through `frames` inputs."""
    return ("--resize", f"{max(1, frames // 2)}:{WIDTH // 2}x{HEIGHT // 2}")


def rotate_args(frames: int) -> tuple[str, ...]:
    """`--resize` to the transposed size (the same area) halfway through `frames` inputs."""
    return ("--resize", f"{max(1, frames // 2)}:{HEIGHT}x{WIDTH}")


def rotated_source(clip: Path, frames: int, out: Path) -> None:
    """`frames` inputs of `clip`: the first half as they are, the rest with every plane
    transposed (the size `rotate_args` switches to)."""
    luma, chroma = WIDTH * HEIGHT, WIDTH * HEIGHT // 4
    with clip.open("rb") as src, out.open("wb") as dst:
        for index in range(frames):
            picture = src.read(luma + 2 * chroma)
            if index < max(1, frames // 2):
                dst.write(picture)
                continue
            for start, width, height in ((0, WIDTH, HEIGHT),
                                         (luma, WIDTH // 2, HEIGHT // 2),
                                         (luma + chroma, WIDTH // 2, HEIGHT // 2)):
                end = start + width * height
                for column in range(width):  # a source column is a transposed row
                    dst.write(picture[start + column:end:width])


def resized_source(clip: Path, frames: int, out: Path) -> None:
    """`frames` inputs of `clip`: the first half at full size, the rest subsampled
    two to one in each direction (the size `resize_args` switches to)."""
    luma, chroma = WIDTH * HEIGHT, WIDTH * HEIGHT // 4
    with clip.open("rb") as src, out.open("wb") as dst:
        for index in range(frames):
            picture = src.read(luma + 2 * chroma)
            if index < max(1, frames // 2):
                dst.write(picture)
                continue
            for start, width, height in ((0, WIDTH, HEIGHT),
                                         (luma, WIDTH // 2, HEIGHT // 2),
                                         (luma + chroma, WIDTH // 2, HEIGHT // 2)):
                for row in range(0, height, 2):
                    offset = start + row * width
                    dst.write(picture[offset:offset + width:2])


def repeat_source(clip: Path, frames: int, out: Path) -> None:
    """`frames` input frames of `clip`, each source frame shown HOLD_REPEATS times."""
    size = WIDTH * HEIGHT * 3 // 2
    with clip.open("rb") as src, out.open("wb") as dst:
        for index in range(frames):
            if index % HOLD_REPEATS == 0:
                picture = src.read(size)
            dst.write(picture)


def timestamps(frames: int, out: Path) -> None:
    """mkvmerge v2 timestamps of `frames` inputs at the uneven TIMESTAMP_STEPS_MS."""
    lines, now = ["# timestamp format v2"], 0
    for index in range(frames):
        lines.append(str(now))
        now += TIMESTAMP_STEPS_MS[index % len(TIMESTAMP_STEPS_MS)]
    out.write_text("\n".join(lines) + "\n")


def key_offsets(out: Path) -> None:
    """A `--key-offsets` file for the first key: KEY_MAP_OFFSETS on each half."""
    cols, rows = -(-WIDTH // KEY_MAP_CELL), -(-HEIGHT // KEY_MAP_CELL)
    row = " ".join(str(KEY_MAP_OFFSETS[col >= cols // 2]) for col in range(cols))
    out.write_text("frame 0\n" + (row + "\n") * rows)


def encode(binary: Path, args: list[str], work: Path, tag: str) -> tuple[str, list[tuple]]:
    """(SHA-256 of the stream, its `--layer-md5` rows), or ("FAILED: ...", [])."""
    stream, layers = work / f"{tag}.bin", work / f"{tag}.layers.csv"
    run = subprocess.run([str(binary), *args, "--output", str(stream), "--layer-md5",
                          str(layers)], capture_output=True, text=True, stdin=subprocess.DEVNULL)
    try:
        if run.returncode:
            return "FAILED: " + run.stderr.strip()[-300:], []
        with layers.open(newline="") as log:
            rows = [tuple(row) for row in csv.reader(log)][1:]
        return hashlib.sha256(stream.read_bytes()).hexdigest(), rows
    finally:
        stream.unlink(missing_ok=True)
        layers.unlink(missing_ok=True)


def replay_lines(log: Path) -> str:
    """The `--qp-replay` text of a `--rate-log`: each key's quantizer, each inter
    picture's quantizer and level, `-` (the plan) for an input coded neither way."""
    def line(row: dict) -> str:
        if row["type"] == "Key":
            return row["qp"]
        return f"{row['qp']} {row['level_q']}" if row["type"] == "Inter" else "-"
    return "\n".join(map(line, read_log(log))) + "\n"


def record_replay(binary: Path, args: list[str], work: Path, tag: str) -> list[str] | str:
    """The --qp-replay arguments of `binary`'s own coding of `args`, or the error."""
    stream, log, replay = (work / f"{tag}.{ext}" for ext in ("bin", "rate.csv", "replay"))
    run = subprocess.run([str(binary), *args, "--output", str(stream), "--rate-log",
                          str(log)], capture_output=True, text=True, stdin=subprocess.DEVNULL)
    try:
        if run.returncode:
            return "FAILED: record: " + run.stderr.strip()[-300:]
        replay.write_text(replay_lines(log))
        return ["--qp-replay", str(replay)]
    finally:
        stream.unlink(missing_ok=True)
        log.unlink(missing_ok=True)


def first_difference(old: list[tuple], new: list[tuple]) -> str:
    """The first `--layer-md5` row that differs, as `row N: OLD -> NEW`."""
    for index, (a, b) in enumerate(zip(old, new)):
        if a != b:
            return f"row {index}: {','.join(a)} -> {','.join(b)}"
    if len(old) != len(new):
        return f"{len(old)} -> {len(new)} rows"
    return "same pictures, different bytes (container or headers)"


def jobs_for(codecs: list[str], chosen: list[Feature], a, work: Path) -> list[tuple]:
    """(codec, feature, encode arguments) of every stream that can run."""
    clip = a.clip_dir / f"{CLIP}.yuv"
    repeated, times = work / "repeated.yuv", work / "times.txt"
    repeats = ("hold", "drop_repeat", "l2_hold")
    if any(f.name in repeats for f in chosen):
        repeat_source(clip, a.frames, repeated)
    resizes, resized = ("resize", "l2_resize"), work / "resized.yuv"
    if any(f.name in resizes for f in chosen):
        resized_source(clip, a.frames, resized)
    rotates, rotated = ("rotate", "l2_rotate"), work / "rotated.yuv"
    if any(f.name in rotates for f in chosen):
        rotated_source(clip, a.frames, rotated)
    timestamps(a.frames, times)
    key_map = work / "key_offsets.txt"
    key_offsets(key_map)
    jobs = []
    for codec in codecs:
        for feature in chosen:
            if feature.name in REFRESH_FEATURES and codec in NO_REFRESH:
                continue
            if feature.spatial and codec not in SPATIAL_CODECS:
                continue
            source = repeated if feature.name in repeats else a.clip_dir / f"{feature.clip}.yuv"
            source = resized if feature.name in resizes else source
            source = rotated if feature.name in rotates else source
            extra = {
                "timestamps": ["--timestamps", str(times)],
                "key_offsets": ["--key-offsets", str(key_map)],
                "drop": ["--max-qp", str(DROP_MAX_QP[codec])],
                "drop_l2": ["--max-qp", str(MARGINAL_DROP_MAX_QP[codec])],
                "drop_repeat": ["--max-qp", str(MARGINAL_DROP_MAX_QP[codec])],
                "replay": list(REPLAY_KEY_AQ.get(codec, ())),
            }.get(feature.name, [])
            args = ["encode", "--codec", codec, "--width", str(WIDTH), "--height",
                    str(HEIGHT), "--fps", str(FPS), "--frames", str(a.frames), "--input",
                    str(source), "--bitrate", str(feature.kbps), "--buffer-ms",
                    str(feature.buffer_ms), "--intra-period", str(feature.key_period),
                    *feature.args, *extra]
            jobs.append((codec, feature.name, args))
    return jobs


def coded(binary: Path, args: list[str], work: Path, tag: str) -> tuple[str, list[tuple]]:
    """`binary`'s stream of `args` (replayed from its own log for `replay`)."""
    if tag.endswith("-replay"):
        replay = record_replay(binary, args, work, f"{tag}-record")
        if isinstance(replay, str):
            return replay, []
        args = [*args, *replay]
    return encode(binary, args, work, tag)


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("binary", type=Path)
    ap.add_argument("--against", type=Path, help="compare with this binary's streams")
    ap.add_argument("--old-param", action="append", default=[], metavar="NAME=VALUE",
                    help="with --against: a parameter for the old binary's encodes only")
    ap.add_argument("--record", action="store_true", help=f"write {RECORD.name}")
    ap.add_argument("--codecs", default=",".join(CODECS))
    ap.add_argument("--features", default="", help="comma-separated subset (default: all)")
    ap.add_argument("--frames", type=int, default=60)
    ap.add_argument("--jobs", type=int, default=8)
    ap.add_argument("--clip-dir", type=Path, default=CLIP_DIR)
    a = ap.parse_args(argv)
    codecs = a.codecs.split(",")
    known = features(a.frames)
    wanted = a.features.split(",") if a.features else [f.name for f in known]
    unknown = sorted({*(c for c in codecs if c not in CODECS),
                      *(w for w in wanted if w not in {f.name for f in known})})
    if unknown:
        ap.error(f"unknown codec or feature: {', '.join(unknown)} (codecs: "
                 f"{', '.join(CODECS)}; features: {', '.join(f.name for f in known)})")
    if a.record and a.against:
        ap.error("--record stores one binary's streams: no --against")
    chosen = [f for f in known if f.name in wanted]
    for path in {a.clip_dir / f"{CLIP}.yuv", *(a.clip_dir / f"{f.clip}.yuv" for f in chosen)}:
        if not path.is_file():
            ap.error(f"{path}: no such clip")
    old_params = [arg for param in a.old_param for arg in ("--param", param)]
    with tempdirs.temp_dir("rc-feature-identity") as scratch:
        work = Path(scratch)
        jobs = jobs_for(codecs, chosen, a, work)
        if not jobs:
            ap.error("no requested stream can run")
        with ThreadPoolExecutor(a.jobs) as pool:
            def run(job):
                codec, name, args = job
                new = coded(a.binary, args, work, f"{codec}-new-{name}")
                old = (coded(a.against, [*args, *old_params], work, f"{codec}-old-{name}")
                       if a.against else None)
                return job, new, old
            results = list(pool.map(run, jobs))
    stored = json.loads(RECORD.read_text()) if RECORD.is_file() else {}
    totals: dict[str, list[int]] = {}
    for (codec, name, _), (new, new_rows), old in results:
        key = f"{codec}/{name}/{a.frames}"
        failed = new.startswith("FAILED") or (old is not None and old[0].startswith("FAILED"))
        if a.record and not failed:
            stored[key] = new
        expected = old[0] if old is not None else stored.get(key)
        same = not failed and new == expected
        count = totals.setdefault(name, [0, 0])
        count[0] += same
        count[1] += 1
        if same:
            detail = "identical" if not a.record else "recorded"
        elif failed:
            detail = f"{new[:200]} | {old[0][:200] if old else ''}"
        elif old is not None:
            detail = "DIFFER " + first_difference(old[1], new_rows)
        else:
            detail = "not recorded" if expected is None else "DIFFERS from the record"
        print(f"{codec:5} {name:12} {detail}", flush=True)
    if a.record:
        RECORD.write_text(json.dumps(dict(sorted(stored.items())), indent=1) + "\n")
    print("\nfeature      identical")
    for name, (same, total) in totals.items():
        print(f"{name:12} {same}/{total}")
    # A failed encode is a stream not identical: the run fails with it.
    return 0 if all(same == total for same, total in totals.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
