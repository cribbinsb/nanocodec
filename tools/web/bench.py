#!/usr/bin/env python3
"""WASM vs native decode/encode speed benchmark for the browser codec module.

Encodes a fixed stream set with the native CLI at HEAD (crowd/pan/static,
720p and 360p, two CBR targets, 150 frames), then times

* native decode (`nanocodec decode`, output to /dev/null), and
* WASM decode under node with SIMD128 (`bench-runner.mjs decode`: the demo's
  `BrowserDecoder.decode`, i.e. decode + I420->RGBA + copy out of WASM memory),

checking that the WASM decoder's I420 output hashes equal the native
decoder's. It also times WASM encode at the demo's settings (640x360, 15 fps,
300 kbps CBR, 600 kbps peak, 1 s buffer, 30 s keyframes, Default preset)
against the native CLI at the same settings.

Every timing is single-threaded wall time, the best of `--repeat` passes, run
one at a time. On a loaded host compare ratios, not absolute fps. Streams live
under the work directory (bitstreams only, keyed by the encoder binary); no
YUV is written.

    python3 tools/web/bench.py --bin $CARGO_TARGET_DIR/release [--pkg web/pkg] \
        [--codecs h264,hevc,av1,vp9,av2,vvc] [--skip-encode] [--json out.json]
"""

from __future__ import annotations

import argparse
import concurrent.futures
import hashlib
import json
import os
import subprocess
import sys
import time
from dataclasses import dataclass
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
DATA = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data"))
RUNNER = REPO / "tools/web/bench-runner.mjs"
CODECS = ("h264", "hevc", "av1", "vp9", "av2", "vvc")
# Annex-B stream extensions; the other codecs are stored as IVF.
ANNEX_B_EXTENSIONS = {"h264": "264", "hevc": "hevc", "vvc": "vvc"}
FRAMES = 150
# (label, clip directory, clip names): one clip per content class.
RESOLUTIONS = {
    "720p": ("quick", ("crowd_mot17_09", "pan_jaad_0117", "static_chirla_s000c3")),
    "360p": (
        "quick360",
        ("crowd_mot17_09_360p", "pan_jaad_0117_360p", "static_chirla_s000c3_360p"),
    ),
}
# CBR targets per resolution. 360p stays at <= 50 % of its sources' bitrate
# (crowd_mot17_09_360p is ~750 kbps), so its high target is 300, not 1200.
TARGETS_KBPS = {"720p": (300, 1200), "360p": (150, 300)}
PEAK_FACTOR = 2
BUFFER_MS = 1000
# The demo's defaults (web/index.html, web/panel.js).
DEMO = {"res": "360p", "fps": 15, "kbps": 300, "peak": 600, "buffer_ms": 1000, "key_s": 30}


@dataclass(frozen=True)
class Clip:
    name: str
    yuv: Path
    width: int
    height: int
    fps: float
    res: str


def load_clips() -> list[Clip]:
    clips = []
    for res, (setname, names) in RESOLUTIONS.items():
        index = {c["name"]: c for c in json.loads((DATA / f"clips/{setname}.json").read_text())["clips"]}
        for name in names:
            c = index[name]
            clips.append(Clip(name, DATA / c["yuv"], c["width"], c["height"], c["fps"], res))
    return clips


def sha256_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def stream_path(work: Path, codec: str, clip: Clip, kbps: int) -> Path:
    ext = ANNEX_B_EXTENSIONS.get(codec, "ivf")
    return work / f"{clip.name}.{kbps}k.{codec}.{ext}"


def encode_args(nanocodec: Path, codec: str, clip: Clip, kbps: int, frames: int, fps, out) -> list[str]:
    return [
        str(nanocodec), "encode", "--codec", codec, "--input", str(clip.yuv),
        "--width", str(clip.width), "--height", str(clip.height), "--fps", str(fps),
        "--bitrate", str(kbps), "--peak-bitrate", str(PEAK_FACTOR * kbps),
        "--buffer-ms", str(BUFFER_MS), "--frames", str(frames), "--output", str(out),
    ]


def make_streams(nanocodec: Path, work: Path, codecs, clips, workers: int) -> list[tuple]:
    jobs = []
    for codec in codecs:
        for clip in clips:
            for kbps in TARGETS_KBPS[clip.res]:
                jobs.append((codec, clip, kbps, stream_path(work, codec, clip, kbps)))
    todo = [j for j in jobs if not j[3].exists()]
    print(f"streams: {len(jobs)} ({len(todo)} to encode)", file=sys.stderr)

    def run(job):
        codec, clip, kbps, out = job
        tmp = out.with_suffix(out.suffix + ".part")
        subprocess.run(["nice", "-n", "19", *encode_args(nanocodec, codec, clip, kbps, FRAMES, clip.fps, tmp)],
                       check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        tmp.rename(out)

    with concurrent.futures.ThreadPoolExecutor(workers) as pool:
        list(pool.map(run, todo))
    return jobs


def best_wall(command: list[str], repeat: int) -> float:
    best = float("inf")
    for _ in range(repeat):
        start = time.perf_counter()
        subprocess.run(command, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        best = min(best, time.perf_counter() - start)
    return best


def native_decode_hash(nanocodec: Path, codec: str, stream: Path) -> str:
    proc = subprocess.Popen([str(nanocodec), "decode", "--codec", codec, "--input", str(stream),
                             "--output", "/dev/stdout"], stdout=subprocess.PIPE)
    digest = hashlib.sha256()
    for chunk in iter(lambda: proc.stdout.read(1 << 20), b""):
        digest.update(chunk)
    if proc.wait() != 0:
        raise RuntimeError(f"native decode failed: {stream}")
    return digest.hexdigest()


def node(*args: str) -> dict:
    out = subprocess.run(["node", str(RUNNER), *args], check=True, capture_output=True, text=True)
    return json.loads(out.stdout)


def bench_decode(nanocodec: Path, pkg: Path, jobs, repeat: int) -> list[dict]:
    rows = []
    for codec, clip, kbps, stream in jobs:
        wasm = node("decode", "--pkg", str(pkg), "--codec", codec, "--stream", str(stream),
                    "--repeat", str(repeat), "--hash")
        native_s = best_wall([str(nanocodec), "decode", "--codec", codec, "--input", str(stream),
                              "--output", "/dev/null"], repeat)
        exact = wasm["i420_sha256"] == native_decode_hash(nanocodec, codec, stream)
        row = {
            "codec": codec, "clip": clip.name, "res": clip.res, "kbps_target": kbps,
            "kbps_actual": round(stream.stat().st_size * 8 * clip.fps / wasm["frames"] / 1000, 1),
            "frames": wasm["frames"], "wasm_ms_per_frame": wasm["ms_per_frame"],
            "wasm_fps": wasm["fps"], "wasm_max_frame_ms": wasm["max_frame_ms"],
            "wasm_pass_totals_ms": wasm["pass_totals_ms"],
            "native_fps": round(wasm["frames"] / native_s, 2), "bit_exact": exact,
            # Split of wasm_ms_per_frame, when the module separates the hand-off.
            "wasm_decode_ms": wasm.get("decode_ms_per_frame"),
            "wasm_display_ms": wasm.get("display_ms_per_frame"),
        }
        rows.append(row)
        print(f"decode {codec:4} {clip.name:28} {kbps:5}k wasm {row['wasm_fps']:8.1f} fps "
              f"native {row['native_fps']:8.1f} fps exact={exact}", file=sys.stderr)
        if not exact:
            raise SystemExit(f"WASM decode differs from native: {stream}")
    return rows


def bench_encode(nanocodec: Path, pkg: Path, work: Path, codecs, clips, repeat: int) -> list[dict]:
    rows = []
    for codec in codecs:
        for clip in (c for c in clips if c.res == DEMO["res"]):
            wasm = node("encode", "--pkg", str(pkg), "--codec", codec, "--yuv", str(clip.yuv),
                        "--width", str(clip.width), "--height", str(clip.height),
                        "--frames", str(FRAMES), "--fps", str(DEMO["fps"]),
                        "--kbps", str(DEMO["kbps"]), "--peak-kbps", str(DEMO["peak"]),
                        "--buffer-ms", str(DEMO["buffer_ms"]), "--key-seconds", str(DEMO["key_s"]),
                        "--repeat", str(repeat))
            out = work / f"native-encode.{codec}.out"
            command = [str(nanocodec), "encode", "--codec", codec, "--input", str(clip.yuv),
                       "--width", str(clip.width), "--height", str(clip.height),
                       "--fps", str(DEMO["fps"]), "--bitrate", str(DEMO["kbps"]),
                       "--peak-bitrate", str(DEMO["peak"]), "--buffer-ms", str(DEMO["buffer_ms"]),
                       "--intra-period", str(DEMO["key_s"] * DEMO["fps"]),
                       "--frames", str(FRAMES), "--output", str(out)]
            native_s = best_wall(command, repeat)
            out.unlink(missing_ok=True)
            row = {"codec": codec, "clip": clip.name, "res": clip.res, "frames": FRAMES,
                   "wasm_fps": wasm["fps"], "wasm_ms_per_frame": wasm["ms_per_frame"],
                   "wasm_kbps": wasm["achieved_kbps"], "wasm_pass_totals_ms": wasm["pass_totals_ms"],
                   "native_fps": round(FRAMES / native_s, 2)}
            rows.append(row)
            print(f"encode {codec:4} {clip.name:28} wasm {row['wasm_fps']:7.1f} fps "
                  f"native {row['native_fps']:7.1f} fps", file=sys.stderr)
    return rows


def aggregate(rows: list[dict], keys: tuple[str, ...]) -> list[dict]:
    """Frame-weighted fps per group: total frames over total time."""
    groups: dict[tuple, list[dict]] = {}
    for r in rows:
        groups.setdefault(tuple(r[k] for k in keys), []).append(r)
    out = []
    for key, members in groups.items():
        frames = sum(r["frames"] for r in members)
        wasm = frames / sum(r["frames"] / r["wasm_fps"] for r in members)
        native = frames / sum(r["frames"] / r["native_fps"] for r in members)
        row = {**dict(zip(keys, key)), "wasm_fps": wasm, "native_fps": native,
               "wasm_ms": 1000 / wasm, "native_ms": 1000 / native, "ratio": native / wasm}
        if all(r.get("wasm_decode_ms") is not None for r in members):
            row["decode_ms"] = sum(r["frames"] * r["wasm_decode_ms"] for r in members) / frames
            row["display_ms"] = row["wasm_ms"] - row["decode_ms"]
            row["ratio"] = row["decode_ms"] / row["native_ms"]
        out.append(row)
    return out


def markdown(decode_rows, encode_rows) -> str:
    # WASM fps/ms: the demo's per-frame cost (decode + RGBA hand-off). The
    # ratio compares like with like: native decode against WASM decode alone
    # when the module separates the hand-off, else against the whole cost.
    lines = ["| Codec | Res | Target kbps | WASM fps | WASM ms/f | of which display | Native fps | WASM/native |",
             "|---|---|---:|---:|---:|---:|---:|---:|"]
    for a in aggregate(decode_rows, ("codec", "res", "kbps_target")):
        display = f"{a['display_ms']:.2f}" if "display_ms" in a else "n/a"
        lines.append(f"| {a['codec']} | {a['res']} | {a['kbps_target']} | {a['wasm_fps']:.0f} | "
                     f"{a['wasm_ms']:.2f} | {display} | {a['native_fps']:.0f} | {a['ratio']:.2f}x |")
    if encode_rows:
        lines += ["", "| Codec | WASM encode fps | WASM ms/f | Native fps | WASM/native time |",
                  "|---|---:|---:|---:|---:|"]
        for a in aggregate(encode_rows, ("codec",)):
            lines.append(f"| {a['codec']} | {a['wasm_fps']:.1f} | {a['wasm_ms']:.1f} | "
                         f"{a['native_fps']:.1f} | {a['ratio']:.2f}x |")
    return "\n".join(lines)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--bin", type=Path, required=True, help="native release dir with `nanocodec`")
    parser.add_argument("--stream-bin", type=Path, help="encoder release dir for the streams (default --bin)")
    parser.add_argument("--pkg", type=Path, default=REPO / "web/pkg")
    parser.add_argument("--work", type=Path, default=DATA / "work/wasm-bench")
    parser.add_argument("--codecs", default=",".join(CODECS))
    parser.add_argument("--res", default=",".join(RESOLUTIONS))
    parser.add_argument("--repeat", type=int, default=3)
    parser.add_argument("--workers", type=int, default=8, help="parallel stream encodes (timing is serial)")
    parser.add_argument("--skip-decode", action="store_true")
    parser.add_argument("--skip-encode", action="store_true")
    parser.add_argument("--json", type=Path)
    args = parser.parse_args()

    nanocodec = args.bin / "nanocodec"
    encoder = (args.stream_bin or args.bin) / "nanocodec"
    codecs = args.codecs.split(",")
    clips = [c for c in load_clips() if c.res in args.res.split(",")]
    work = args.work / sha256_file(encoder)[:16]
    work.mkdir(parents=True, exist_ok=True)

    decode_rows = encode_rows = []
    if not args.skip_decode:
        jobs = make_streams(encoder, work, codecs, clips, args.workers)
        decode_rows = bench_decode(nanocodec, args.pkg, jobs, args.repeat)
    if not args.skip_encode:
        encode_rows = bench_encode(nanocodec, args.pkg, work, codecs, clips, args.repeat)
    report = {"date": time.strftime("%Y-%m-%d %H:%M"), "load_1min": os.getloadavg()[0],
              "native_sha256": sha256_file(nanocodec),
              "wasm_sha256": sha256_file(args.pkg / "nc_web_bg.wasm"),
              "node": subprocess.run(["node", "--version"], capture_output=True, text=True).stdout.strip(),
              "decode": decode_rows, "encode": encode_rows}
    if args.json:
        args.json.write_text(json.dumps(report, indent=1))
    print(markdown(decode_rows, encode_rows))
    print(f"\nload {report['load_1min']:.1f}, node {report['node']}, wasm {report['wasm_sha256'][:12]}")


if __name__ == "__main__":
    main()
