#!/usr/bin/env python3
"""Rate-control stability test (docs/rate-control-spec.md): real clips through the real
encoder, eight gross checks (eval/nceval/rc_stability.py), a compliance table and one PNG
per clip of bits and quality per 4-frame chunk over time, one line per structure.

  rc_stability.py run --binary BIN [--tier quick|full] [--out DIR] [--workers 8]
  rc_stability.py logs DIR...      # check existing runs: DIR/meta.json + {ARM}.rate.csv/.sse.csv
  rc_stability.py run ... --references   # also the reference encoders, for calibration
  rc_stability.py run ... --baseline DIR # quality and rate change against an earlier run's
                                         # DIR/runs.json (same runs matched by name)

quick: 4 clips x H.264 and AV1 medium x 4 structures x 1 rate (32 encodes, about a minute
on 8 cores); full: 16 clips x 6 codecs x {fastest, medium} x 4 structures x 2 rates
plus the declared hard cases (HARD_CASES: 48 more encodes) (about 1,540 encodes of up to 300
frames, about 10 minutes on 8 cores). Local only. Clips come
from the dev sets (never rated or sealed clips) by name, checked against the manifest's
SHA-256; a missing clip is reported loudly and the run fails. Each clip is decoded once to a
scratch YUV, deleted with the streams when its encodes are parsed. Exit status 1 on any FAIL.
"""

from __future__ import annotations

import argparse
import concurrent.futures as cf
import csv
import hashlib
import json
import os
import shutil
import statistics
import subprocess
import sys
from collections import Counter, defaultdict
from dataclasses import dataclass
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "eval"))

from nceval import fairness, rate_ladder  # noqa: E402
from nceval import rc_stability as rc  # noqa: E402

DATA = Path.home() / "nanocodec-data"
ANCHORS = DATA / "anchors" / "x86_64-opt-bp4" / "bin"
#: The calibration references (benchmark families, nceval.fairness): their stream suffix.
REFERENCES = {"x264-veryfast": ".264", "libvpx-vp9-cpu9": ".ivf", "svtav1-m12": ".ivf"}
CLIPS = DATA / "clips"
DEV_SETS = ("devtwin_a", "vc1k_devrep_a", "aomctc_devrep_a")
DEFAULT_OUT = DATA / "scratch" / "rc-spec" / "run"
STRUCTURES = {"flat": ["--temporal-layers", "1"], "l1t2": ["--temporal-layers", "2"],
              "l1t3": ["--temporal-layers", "3"], "adaptive": []}
FASTEST = {"h264": "veryfast", "hevc": "faster", "av1": "ultrafast", "vp9": "veryfast",
           "av2": "veryfast", "vvc": "faster"}
KEY_INTERVAL = 150
#: The declared clips: content classes and hard cases (cuts and flashes, static, pans,
#: low light, film rate, high motion, long clips with periodic keys).
QUICK_CLIPS = ("at_ho_caltech_set08_v005", "at_ho_ucf_crimes_normal_videos283_x264",
               "at_ho_wm_night_shanghai_bund_fireworks_show_20250502_vi",
               "vc1k_android_indoor_fastmotion_goodlight_720x1280_30_3683766437")
FULL_CLIPS = QUICK_CLIPS + (
    "at_ho_epic_kitchens_p03_111", "at_ho_wm_city_lexington_av_63_st_escalator_video_vc",
    "at_ho_wm_drone_drone_video_of_albu_and_its_manor_july_2",
    "at_ho_wm_music_lightning_safety_awareness_week_detectin_367d",
    "at_ho_wm_night_urban_fox_at_night", "at_ho_wm_night_night_of_the_living_dead_ten_minutes_to_",
    "am_ho_wm_texture_nohsngithiang_falls",
    "vc1k_android_indoor_slowmotion_lowlight_720x1280_30_3685145382",
    "vc1k_android_outdoor_mediummotion_goodlight_720x1280_30_3686945131",
    "ctcdev_MixedCoding_NewsIntroAnchor_1280x720_2997fps",
    "ctcdev_Crosswalk_1280x720_5994fps_10bit_420", "ctcdev_SparksElevator_480x270p_5994_10bit")
#: Threshold calibration: ours (H.264 medium) beside the references on eight clips.
CALIBRATION_CLIPS = FULL_CLIPS[:4] + ("at_ho_epic_kitchens_p03_111",
                                      "at_ho_wm_music_lightning_safety_awareness_week_detectin_367d",
                                      "ctcdev_MixedCoding_NewsIntroAnchor_1280x720_2997fps",
                                      "vc1k_android_outdoor_mediummotion_goodlight_720x1280_30_3686945131")
TIERS = {
    "quick": dict(clips=QUICK_CLIPS, codecs=("h264", "av1"), presets=("medium",), rungs=(500,),
                  frames=150),
    "calibrate": dict(clips=CALIBRATION_CLIPS, codecs=("h264",), presets=("medium",),
                      rungs=(300, 800), frames=300),
    "full": dict(hard_cases=True, clips=FULL_CLIPS,
                 codecs=("h264", "hevc", "av1", "vp9", "av2", "vvc"),
                 presets=("fastest", "medium"), rungs=(300, 800), frames=300),
}


def manifest() -> dict[str, dict]:
    out = {}
    for name in DEV_SETS:
        for clip in json.loads((CLIPS / f"{name}.json").read_text())["clips"]:
            out[clip["name"]] = clip
    return out


def find_clip(clips: dict[str, dict], name: str) -> dict:
    hits = [c for n, c in clips.items() if n.startswith(name)]
    if len(hits) != 1:
        raise SystemExit(f"clip {name!r}: {len(hits)} matches in {', '.join(DEV_SETS)}")
    return hits[0]


def fps_of(clip: dict) -> tuple[int, int]:
    return rate_ladder.frame_rate(clip["fps"])


def decode_command(clip: dict, frames: int) -> list[str]:
    """ffmpeg argv writing the clip's first frames as 8-bit I420 to stdout."""
    path = DATA / clip["yuv"]
    head = ["ffmpeg", "-v", "error", "-nostdin"]
    tail = ["-frames:v", str(frames), "-pix_fmt", "yuv420p", "-f", "rawvideo", "-"]
    if path.suffix == ".zst":
        # the stored set is already 8-bit 4:2:0 (recipe aomctc-bp3-convert); `bit_depth` is
        # the original's: the frame-count checks catch a wrong reading
        raw = "yuv420p"
        num, den = fps_of(clip)
        return ["sh", "-c", "zstd -dc -- \"$0\" | \"$@\"", str(path), *head, "-f", "rawvideo",
                "-pix_fmt", raw, "-s", f"{clip['width']}x{clip['height']}", "-r",
                f"{num}/{den}", "-i", "-", *tail]
    return [*head, "-i", str(path), "-map", "0:v:0", *tail]


def check_hash(clip: dict) -> None:
    path = DATA / clip["yuv"]
    if not path.exists():
        raise SystemExit(f"MISSING CLIP {clip['name']}: {path} (the test cannot run without it)")
    expected = clip.get("sha256")
    if expected:
        digest = hashlib.sha256(path.read_bytes()).hexdigest()
        if digest != expected:
            raise SystemExit(f"CLIP CHANGED {clip['name']}: sha256 {digest} != {expected}")


def frame_bytes(clip: dict) -> int:
    return clip["width"] * clip["height"] * 3 // 2


def source_evidence(command: list[str], clip: dict, expected: int) -> rc.Evidence:
    """The source's content evidence; exactly `expected` whole frames or an error."""
    size, luma = frame_bytes(clip), clip["width"] * clip["height"]
    with subprocess.Popen(command, stdout=subprocess.PIPE) as proc:
        def frames():
            while chunk := proc.stdout.read(size):
                if len(chunk) < size:
                    raise RuntimeError(f"{clip['name']}: source ends in a partial frame")
                yield chunk[:luma]
        result = rc.evidence(rc.luma_frames(frames(), clip["width"], clip["height"]))
    if proc.returncode:
        raise RuntimeError(f"{clip['name']}: source reader exited {proc.returncode}")
    if len(result.activity) != expected:
        raise RuntimeError(f"{clip['name']}: {len(result.activity)} source frames, "
                           f"{expected} expected")
    return result


def make_run(name: str, codec: str, structure: str, frames: list[rc.Frame], ev: rc.Evidence,
             kbps: float, fps: float, clip: dict, targets: list[float] | None = None,
             disturbance: tuple[int, int] | None = None) -> rc.Run:
    """A checked run; its frames must be exactly the source's (no silent truncation)."""
    if len(frames) != len(ev.activity):
        raise RuntimeError(f"{name}: {len(frames)} coded frames for {len(ev.activity)} source "
                           "frames")
    return rc.check(rc.Run(name, codec, structure, frames, ev, kbps * 1000.0, fps,
                           clip["width"] * clip["height"], targets=targets,
                           disturbance=disturbance))


@dataclass(frozen=True)
class HardCase:
    """A declared stress case: a clip at a rate with mid-stream target changes and requested
    keys (`--rate-change`, `--keyframe`), coded in every codec, preset and structure of the
    tier. Its target per frame is what the checks judge against."""
    clip: str  # a clip name of the tier
    kbps: int
    changes: tuple[tuple[int, int], ...]  # (frame, kbps): the target from that frame on
    keyframes: tuple[int, ...]
    label: str

    def targets(self, frames: int) -> list[float]:
        out, kbps, changes = [], self.kbps, dict(self.changes)
        for i in range(frames):
            kbps = changes.get(i, kbps)
            out.append(kbps * 1000.0)
        return out

    @property
    def disturbance(self) -> tuple[int, int]:
        """(first frame of the changed target, frame the starting target is restored)."""
        frames = sorted(frame for frame, _ in self.changes)
        restored = [frame for frame, kbps in self.changes if kbps == self.kbps]
        return frames[0], (restored[0] if restored else frames[-1])

    def arguments(self) -> list[str]:
        # peak = target, buffer unchanged, as the benchmark's conditions
        return ([a for frame, kbps in self.changes
                 for a in ("--rate-change", f"{frame}:{kbps}:{kbps}")]
                + [a for frame in self.keyframes for a in ("--keyframe", str(frame))])


#: The rate-control agents' starved-key case (static_recovery's pattern): a static clip whose
#: target drops to about 1/8 for one second, with a key requested at the dip's first frame,
#: then returns. A one-frame dip with a forced key can only overrun the shrunken buffer, so
#: it could not tell a correct controller from a broken one (coordinator, 2026-12-05); over
#: a second a correct controller can starve the key, stay inside the buffer and recover.
HARD_CASES = (HardCase("at_ho_ucf_crimes_normal_videos283_x264", 124, ((60, 15), (90, 124)),
                       (60,), "dip15for1s"),)


# --- the existing-logs mode ---------------------------------------------------------------

def constant_target(rate_log: Path) -> float | None:
    """The log's one target (bit/s), or None when it changes mid-stream."""
    with open(rate_log, newline="") as f:
        targets = {float(r["target_bps"]) for r in csv.DictReader(f)}
    return targets.pop() if len(targets) == 1 else None


LOG_ARMS = {"F": "flat", "T2": "l1t2", "L3": "l1t3", "A": "adaptive"}


def runs_from_logs(dirs: list[Path]) -> tuple[dict[str, list[rc.Run]], list[str]]:
    """Runs keyed by clip and rate, and the requested directories that could not be read
    (each one makes the test fail)."""
    clips, out, missing = manifest(), {}, []
    for d in dirs:
        meta_path = d / "meta.json"
        if not meta_path.exists():
            missing.append(f"{d}: no meta.json (its encode did not finish)")
            continue
        meta = json.loads(meta_path.read_text())
        clip = find_clip(clips, meta["clip"])
        num, den = (int(x) for x in meta["fps"].split("/"))
        argv = meta["argv"]
        codec = argv[argv.index("--codec") + 1]
        if any(constant_target(d / f"{arm}.rate.csv") is None for arm in LOG_ARMS):
            missing.append(f"{d}: its target changes mid-stream; the logs mode takes "
                           "constant-target logs only (use `run`, which knows the schedule)")
            continue
        ev = source_evidence(decode_command(clip, meta["frames"]), clip, meta["frames"])
        runs = []
        for arm, structure in LOG_ARMS.items():
            frames = rc.read_logs(d / f"{arm}.rate.csv", d / f"{arm}.sse.csv")
            runs.append(make_run(f"{clip['name'][:40]}|{codec}@medium|{structure}|{meta['kbps']}k",
                                 codec, structure, frames, ev, meta["kbps"], num / den, clip))
        key = f"{clip['name']}|{meta['kbps']}k"
        if key in out:
            raise SystemExit(f"{d}: a second run of {key}")
        out[key] = runs
    return out, missing


# --- the encode mode ----------------------------------------------------------------------

def kbps_for(clip: dict, rung: int) -> int | None:
    kbps = rate_ladder.scaled_kbps(rung, clip["width"], clip["height"], clip["fps"])
    return kbps if rate_ladder.allowed(kbps, clip["source_kbps"]) else None


def encode_clip(binary: Path, clip: dict, tier: dict, out: Path, workers: int,
                references: bool) -> list[rc.Run]:
    frames = min(tier["frames"], clip["frames"])
    work = out / "work" / clip["name"][:48]
    work.mkdir(parents=True, exist_ok=True)
    yuv = work / "source.yuv"
    with open(yuv, "wb") as sink:
        subprocess.run(decode_command(clip, frames), stdout=sink, check=True)
    if yuv.stat().st_size != frames * frame_bytes(clip):
        raise RuntimeError(f"{clip['name']}: decoded {yuv.stat().st_size} bytes, "
                           f"{frames} frames expected")
    num, den = fps_of(clip)
    ev = source_evidence(["cat", "--", str(yuv)], clip, frames)
    jobs = []
    for codec in tier["codecs"]:
        for preset in tier["presets"]:
            rung_name = FASTEST[codec] if preset == "fastest" else "medium"
            for rung in tier["rungs"]:
                kbps = kbps_for(clip, rung)
                if kbps is None:
                    print(f"  {clip['name'][:40]} rung {rung}: over half the source rate, "
                          "not coded", flush=True)
                    continue
                for structure in STRUCTURES:
                    jobs.append((codec, rung_name, structure, kbps, None))
            if tier.get("hard_cases"):
                jobs += [(codec, rung_name, structure, case.kbps, case) for case in HARD_CASES
                         if clip["name"].startswith(case.clip) for structure in STRUCTURES]
    if references:
        for rung in tier["rungs"]:
            kbps = kbps_for(clip, rung)
            if kbps is not None:
                jobs += [(family, "ref", "reference", kbps, None) for family in REFERENCES]

    def one(job):
        codec, preset, structure, kbps, case = job
        if preset == "ref":
            return reference_run(codec, clip, yuv, frames, kbps, ev, work)
        stem = work / f"{codec}-{preset}-{structure}-{kbps}{'-' + case.label if case else ''}"
        argv = [str(binary), "encode", "--codec", codec, "--input", str(yuv),
                "--width", str(clip["width"]), "--height", str(clip["height"]),
                "--fps", f"{num}/{den}", "--frames", str(frames), "--intra-period",
                str(KEY_INTERVAL), "--output", f"{stem}.bin",
                *fairness.own_mode(kbps, None, fairness.conditions()),
                *([] if preset == "medium" else ["--preset", preset]),
                *STRUCTURES[structure], *(case.arguments() if case else []),
                "--rate-log", f"{stem}.rate.csv",
                "--sse-log", f"{stem}.sse.csv", "--sse-reference", str(yuv)]
        done = subprocess.run(argv, capture_output=True, text=True)
        if done.returncode:
            raise RuntimeError(f"{stem.name}: encoder failed: {done.stderr[-400:]}")
        parsed = rc.read_logs(Path(f"{stem}.rate.csv"), Path(f"{stem}.sse.csv"))
        for suffix in (".bin", ".rate.csv", ".sse.csv"):
            Path(f"{stem}{suffix}").unlink()
        rate = f"{kbps}k" + (f"-{case.label}" if case else "")
        name = f"{clip['name'][:40]}|{codec}@{preset}|{structure}|{rate}"
        return make_run(name, codec, structure, parsed, ev, kbps, num / den, clip,
                        case.targets(frames) if case else None,
                        case.disturbance if case else None)
    try:
        with cf.ThreadPoolExecutor(workers) as pool:
            return list(pool.map(one, jobs))
    finally:
        shutil.rmtree(work)


def reference_run(family: str, clip: dict, yuv: Path, frames: int, kbps: int,
                  ev: rc.Evidence, work: Path) -> rc.Run:
    """A reference encoder under the benchmark's CBR command: frame sizes and key flags from
    its packets (ffprobe), luma SSE from decoding its stream (ffmpeg) against the source."""
    import numpy as np
    num, den = fps_of(clip)
    stream = work / f"{family}-{kbps}{REFERENCES[family]}"
    argv = fairness.command(family, "cbr", dict(
        BIN=str(ANCHORS), INPUT=str(yuv), OUTPUT=str(stream), W=clip["width"], H=clip["height"],
        FPS_NUM=num, FPS_DEN=den, N=frames, KEYINT=KEY_INTERVAL, KBPS=kbps, CFG=""))
    done = subprocess.run(argv, capture_output=True, text=True)
    if done.returncode:
        raise RuntimeError(f"{family}: failed: {done.stderr[-400:]}")
    probe = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v", "-show_entries",
                            "packet=size,flags", "-of", "csv=p=0", str(stream)],
                           capture_output=True, text=True, check=True).stdout.split()
    packets = [(int(size), "K" in flags) for size, flags in (line.split(",") for line in probe)]
    width, height = clip["width"], clip["height"]
    size, luma = frame_bytes(clip), width * height
    source = np.memmap(yuv, np.uint8, "r")
    sse = []
    with subprocess.Popen(["ffmpeg", "-v", "error", "-nostdin", "-i", str(stream), "-f",
                           "rawvideo", "-pix_fmt", "yuv420p", "-"], stdout=subprocess.PIPE) as dec:
        while (raw := dec.stdout.read(size)) and len(raw) == size:
            n = len(sse)
            ref = source[n * size:n * size + luma].astype(np.int32)
            got = np.frombuffer(raw, np.uint8, luma).astype(np.int32)
            sse.append(float(((ref - got) ** 2).sum()))
    stream.unlink()
    if not len(packets) == len(sse) == frames:
        raise RuntimeError(f"{family}: {len(packets)} packets, {len(sse)} pictures, {frames} frames")
    coded = [rc.Frame(index=i, key=key, bits=bits * 8, sse_y=e)
             for i, ((bits, key), e) in enumerate(zip(packets, sse))]
    return make_run(f"{clip['name'][:40]}|{family}|flat|{kbps}k", family, "reference", coded,
                    ev, kbps, num / den, clip)


# --- report -------------------------------------------------------------------------------

def group_of(run: rc.Run) -> str:
    return run.codec if run.structure == "reference" else "ours"


def table(runs: list[rc.Run], title: str) -> bool:
    print(f"\n{title}: {len(runs)} runs")
    print(f"{'check':4} {'what':48} {'runs failed':>12} {'fails':>6} {'excused':>8} "
          f"{'incomplete':>10}")
    any_fail = False
    for code, what in rc.CHECKS.items():
        if code == "C3" and not any(f.predicted is not None for r in runs for f in r.frames):
            print(f"{code:4} {what:48} {'N/A: no forecasts in this encoder':>40}")
            continue
        hits = [v for r in runs for v in r.violations if v.check == code]
        fails = [v for v in hits if v.status == rc.FAIL]
        incomplete = [v for v in hits if v.status == rc.INCOMPLETE]
        failing_runs = {r.name for r in runs if any(v.check == code and v.status in
                                                    (rc.FAIL, rc.INCOMPLETE)
                                                    for v in r.violations)}
        any_fail |= bool(fails or incomplete)
        verdict = "FAIL" if fails else "INCOMPLETE" if incomplete else "PASS"
        print(f"{code:4} {what:48} {len(failing_runs):5}/{len(runs):<6} {len(fails):6} "
              f"{len(hits) - len(fails) - len(incomplete):8} {len(incomplete):10}  {verdict}")
    return any_fail


def structure_rates(runs: list[rc.Run]) -> None:
    """The spec's structure comparison: per clip, codec, preset and rate, each structure's
    whole-run rate and their spread (reported; 5 % is far off)."""
    cells = defaultdict(dict)
    for r in runs:
        clip, encoder, _, kbps = r.name.split("|")
        cells[(clip, encoder, kbps)][r.structure] = rc.stats(r)["rate"]
    spreads = sorted(((max(v.values()) - min(v.values()), k, v) for k, v in cells.items()
                      if len(v) > 1), reverse=True)
    if not spreads:
        return
    far = [s for s in spreads if s[0] > 0.05]
    print(f"\nrate spread between structures (max - min, of T): median "
          f"{spreads[len(spreads) // 2][0]:.3f}, max {spreads[0][0]:.3f}; over 0.05 in "
          f"{len(far)}/{len(spreads)} cells")
    for spread, key, rates in spreads[:5]:
        print(f"  {spread:.3f} {'|'.join(key)}: "
              + ", ".join(f"{k} {v:.3f}" for k, v in sorted(rates.items())))


def report(by_clip: dict[str, list[rc.Run]], out: Path) -> bool:
    runs = [r for rs in by_clip.values() for r in rs]
    groups = defaultdict(list)
    for r in runs:
        groups[group_of(r)].append(r)
    if not runs:
        print("\nNO RUNS: nothing was measured")
        return True
    any_fail = table(groups.pop("ours", []), f"OURS on {len(by_clip)} clips")
    for family, members in sorted(groups.items()):
        table(members, f"reference {family} (calibration only, never fails the test)")
    print("\nraw basis (median / max over runs; violation or not):")
    print(f"  {'group':18}" + "".join(f"{k:>18}" for k in rc.stats(runs[0])))
    for name, members in sorted({**groups, "ours": [r for r in runs if group_of(r) == "ours"]}
                                .items()):
        values = [rc.stats(r) for r in members]
        cells = []
        for key in values[0]:
            column = sorted(v[key] for v in values if v[key] == v[key])
            cells.append(f"{column[len(column) // 2]:.2f}/{column[-1]:.2f}" if column else "n/a")
        print(f"  {name:18}" + "".join(f"{c:>18}" for c in cells))
    ours = [r for r in runs if group_of(r) == "ours"]
    share = rc.codings_share(ours)
    print(f"\nre-coding: {100 * share['recoded']:.2f} % of {share['frames']:.0f} frames coded "
          f"more than once (2: {100 * share['codings_2']:.3f} %, 3: "
          f"{100 * share['codings_3']:.3f} %, 4+: {100 * share['codings_4+']:.3f} %)")
    structure_rates(ours)
    print("\nfailing runs by structure:", dict(Counter(r.structure for r in ours if rc.failed(r))),
          "of", dict(Counter(r.structure for r in ours)))
    print("\nworst offenders (per check, by size):")
    for code in rc.CHECKS:
        worst = sorted(((v, r) for r in ours for v in r.violations
                        if v.check == code and v.status == rc.FAIL),
                       key=lambda p: -max(p[0].value, 1 / p[0].value if p[0].value > 0 else 0))
        for v, r in worst[:4]:
            print(f"  {code} {r.name}  {v.where}: {v.detail}")
    summary = [{"run": r.name, "group": group_of(r), "structure": r.structure,
                "violations": [v.__dict__ for v in r.violations]} for r in runs]
    (out / "violations.json").write_text(json.dumps(summary, indent=1))
    print(f"\nevery violation (FAIL and EXCUSED): {out / 'violations.json'}")
    return any_fail


def plot(by_clip: dict[str, list[rc.Run]], out: Path) -> None:
    import matplotlib
    matplotlib.use("Agg")
    import matplotlib.pyplot as plt
    colours = {"flat": "#1f77b4", "l1t2": "#2ca02c", "l1t3": "#d62728", "adaptive": "#9467bd",
               "x264-veryfast": "#8c564b", "libvpx-vp9-cpu9": "#e377c2",
               "svtav1-m12": "#7f7f7f"}
    for clip, runs in by_clip.items():
        cells = defaultdict(list)
        for r in runs:
            head = r.name.split("|")[1] if group_of(r) == "ours" else "references"
            cells[f"{head}|{r.name.rsplit('|', 1)[1]}"].append(r)
        fig, axes = plt.subplots(len(cells), 2, figsize=(14, 2.6 * len(cells)), squeeze=False)
        for row, (cell, members) in enumerate(sorted(cells.items())):
            bits_ax, q_ax = axes[row]
            for r in members:
                t = [c.start / r.fps for c in r.chunks]
                label = r.structure if group_of(r) == "ours" else r.codec
                colour = colours.get(label, "black")
                bits_ax.plot(t, [c.bits / r.channel_bits(c.start, c.end) for c in r.chunks],
                             color=colour,
                             lw=1, label=label)
                q_ax.plot(t, [c.psnr for c in r.chunks], color=colour, lw=1, label=label)
                for v in r.violations:
                    if v.status != rc.FAIL or not v.where.startswith(("chunk", "frame")):
                        continue
                    first = int(v.where.split()[1].split("-")[0])
                    chunk = r.chunk_of(first)
                    if chunk:
                        bits_ax.annotate(v.check, (chunk.start / r.fps,
                                                   chunk.bits / r.channel_bits(chunk.start,
                                                                               chunk.end)),
                                         color=colour, fontsize=7)
            for c in members[0].chunks:
                if c.changed:
                    for ax in (bits_ax, q_ax):
                        ax.axvspan(c.start / members[0].fps, c.end / members[0].fps,
                                   color="#cccccc", alpha=0.4, lw=0)
            bits_ax.set_ylabel("chunk bits / allowance")
            bits_ax.set_yscale("log")
            q_ax.set_ylabel("chunk PSNR-Y (dB)")
            bits_ax.set_title(cell, fontsize=9, loc="left")
            bits_ax.legend(fontsize=7, loc="upper right")
        for ax in axes[-1]:
            ax.set_xlabel("seconds (grey: source changed)")
        fig.tight_layout()
        fig.savefig(out / f"{clip[:60].replace('|', '-')}.png", dpi=80)
        plt.close(fig)
    print(f"plots: {out}/*.png")


#: A run this much worse in PSNR-YUV than its baseline run is counted (owner: the quality
#: impact of a rate-control change must be visible beside its compliance).
WORSE_DB = 0.3


def save_runs(by_clip: dict[str, list[rc.Run]], out: Path) -> None:
    """Per run of ours: sequence PSNR-YUV, rate and verdict, for a later --baseline."""
    rows = {r.name: {"psnr_yuv": r.psnr_yuv(), "rate": rc.stats(r)["rate"], "failed": rc.failed(r),
                     "codings": dict(Counter(min(f.codings, 4) for f in r.frames)),
                     "recovery_frames": (rc.recovery_frames(r, *r.disturbance)
                                         if r.disturbance else None),
                     "planned": {"refinement": [f.index for f in r.frames if f.planned_refinement],
                                 "recovery": [f.index for f in r.frames if f.planned_recovery]},
                     "failed_checks": sorted({v.check for v in r.violations
                                              if v.status in (rc.FAIL, rc.INCOMPLETE)})}
            for runs in by_clip.values() for r in runs if group_of(r) == "ours"}
    (out / "runs.json").write_text(json.dumps(rows, indent=1))


def compare(by_clip: dict[str, list[rc.Run]], baseline: Path) -> None:
    """Per codec@preset: mean PSNR-YUV and rate change against the baseline's same runs,
    runs worse by more than WORSE_DB, and runs that newly fail or newly pass."""
    before = json.loads((baseline / "runs.json").read_text())
    cells = defaultdict(list)
    unmatched = 0
    for runs in by_clip.values():
        for r in runs:
            if group_of(r) != "ours":
                continue
            old = before.get(r.name)
            if old is None or old["psnr_yuv"] is None or r.psnr_yuv() is None:
                unmatched += 1
                continue
            cells[r.name.split("|")[1]].append((r.psnr_yuv() - old["psnr_yuv"],
                                                rc.stats(r)["rate"] - old["rate"],
                                                old["failed"], rc.failed(r), r.name))
    print(f"\nagainst baseline {baseline} ({sum(map(len, cells.values()))} runs matched, "
          f"{unmatched} unmatched):")
    print(f"  {'codec@preset':16} {'runs':>5} {'dPSNR-YUV dB':>13} {'worse>0.3':>10} "
          f"{'d rate (T)':>11} {'new fail':>9} {'new pass':>9}")
    every = []
    for cell, rows in sorted(cells.items()):
        every += rows
        print(f"  {cell:16} {len(rows):5} {statistics.fmean(d for d, *_ in rows):+13.3f} "
              f"{sum(d < -WORSE_DB for d, *_ in rows):10} "
              f"{statistics.fmean(x for _, x, *_ in rows):+11.4f} "
              f"{sum(not a and b for _, _, a, b, _ in rows):9} "
              f"{sum(a and not b for _, _, a, b, _ in rows):9}")
    for d, rate, _, _, name in sorted(every)[:5]:
        print(f"  worst: {d:+.2f} dB, rate {rate:+.3f} T  {name}")


def check_baseline(out: Path, baseline: Path | None) -> None:
    """Refuse a baseline that is the output directory: the run would overwrite its
    runs.json and then compare with itself."""
    if baseline is None:
        return
    if baseline.resolve() == out.resolve():
        raise SystemExit(f"--baseline {baseline} is the --out directory: give the run its own "
                         "--out")
    if not (baseline / "runs.json").exists():
        raise SystemExit(f"--baseline {baseline}: no runs.json")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = parser.add_subparsers(dest="mode", required=True)
    run = sub.add_parser("run")
    run.add_argument("--binary", type=Path, required=True)
    run.add_argument("--tier", choices=TIERS, default="quick")
    run.add_argument("--out", type=Path, default=DEFAULT_OUT)
    run.add_argument("--workers", type=int, default=min(8, os.cpu_count() or 1))
    run.add_argument("--references", action="store_true",
                     help="also code the clips with the reference encoders (calibration)")
    run.add_argument("--clips", help="comma-separated clip names instead of the tier's")
    run.add_argument("--baseline", type=Path, help="an earlier run's --out directory")
    logs = sub.add_parser("logs")
    logs.add_argument("dirs", type=Path, nargs="+")
    logs.add_argument("--out", type=Path, default=DEFAULT_OUT)
    logs.add_argument("--baseline", type=Path, help="an earlier run's --out directory")
    args = parser.parse_args()
    check_baseline(args.out, args.baseline)
    args.out.mkdir(parents=True, exist_ok=True)
    missing: list[str] = []
    if args.mode == "logs":
        by_clip, missing = runs_from_logs(args.dirs)
    else:
        tier, clips, by_clip = TIERS[args.tier], manifest(), {}
        names = args.clips.split(",") if args.clips else tier["clips"]
        chosen = [find_clip(clips, name) for name in names]
        for clip in chosen:
            check_hash(clip)
        for clip in chosen:
            print(f"{clip['name'][:60]} ...", flush=True)
            try:
                by_clip[clip["name"]] = encode_clip(args.binary, clip, tier, args.out,
                                                    args.workers, args.references)
            except (RuntimeError, subprocess.CalledProcessError) as error:
                missing.append(f"{clip['name']}: {error}")  # fails the test, the rest still run
    failed = report(by_clip, args.out)
    save_runs(by_clip, args.out)
    if args.baseline:
        compare(by_clip, args.baseline)
    plot(by_clip, args.out)
    for problem in missing:
        print(f"INCOMPLETE EVIDENCE: {problem}")
    return 1 if failed or missing else 0


if __name__ == "__main__":
    sys.exit(main())
