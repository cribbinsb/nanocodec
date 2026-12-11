#!/usr/bin/env python3
"""Run the standards lens's jobs on a rented machine or this one.

    python3 worker.py prepare            # download, check and unpack the sources
    python3 worker.py run --workers N    # every job of jobs.json not yet done

The worker side of `nceval.ctc` (plan.py writes jobs.json and sources.json).
Run from the run directory; outputs go under out/.

`prepare` downloads each sequence from its public URL (a generic User-Agent),
checks the MD5 the CTC publishes (derf publishes none: the digests are
recorded instead, out/sources.json) and writes the first N frames as raw
I420 to the source tmpfs. No video ever leaves the machine.

`run` codes every job: fixed-QP jobs first, then the CBR jobs, whose target
is the rate their fixed-QP twin reached (here, or `target_kbps` when the twin
ran in an earlier launch). Per job, without any decoded file:

- the encode's user and system CPU time (`os.wait4`, the CTC's "user time");
- the bitstream's payload bytes (IVF file and frame headers not counted: the
  CTC's `.obu` bytes; Annex-B streams counted whole, as HM's files);
- every encoder's timed command is its plain encode (no reconstruction written);
- a standard decoder's output, hashed per frame (MD5) and streamed into the shared
  scorer (tools/bench/score.py LensScorer, staged beside this file: `vmaf --aom_ctc
  v6.0` or the lean set, plus VMAF v1, and XPSNR when staged), against the source:
  the same scored input for every encoder (owner, 2026-12-09: one scoring path). A
  frame our CBR encode held (not in its `--timestamps-out` times) shows the
  previous decoded picture, as a player shows it; a fixed-QP stream must code
  every frame;
- for our streams, after the timed encode and untimed: the job's `conformance`
  re-run with `--recon` must write the same bitstream, and every standard
  decoder's per-frame hashes must equal its coded pictures;
- jobs staged with `xpsnr`: XPSNR per frame and plane as well (the shared scorer's lens
  profile, our VMAFx build on the CPU). Reported only, never in J.

Each job writes out/results/<id>.json (or out/results/<id>.failed) and prints
one line, `job k/n ok|FAILED <id>`; a rerun skips finished jobs, and a run with a
failed job exits 1. A run directory of the older scoring protocol is refused (SCORING).
`prepare` needs only the standard library; `run` imports the staged scorer (numpy,
xxhash).
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import subprocess
import sys
import threading
import time
import urllib.request
from concurrent.futures import ProcessPoolExecutor, as_completed
from pathlib import Path

OUT = Path("out")
RESULTS = OUT / "results"
HASHES = OUT / "hashes"
USER_AGENT = "ctc-eval/1.0"
DOWNLOAD_CHUNK = 1 << 22
PIPE_CHUNK = 1 << 20
STDERR_TAIL_LINES = 12
IVF_FILE_HEADER = 32
IVF_FRAME_HEADER = 12
IVF_SIZE_FIELD = 4
#: The run directory's metric tools (plan.stage): libvmaf, the VMAF v1 model and the VMAFx
#: build that scores XPSNR. Which features they run, and how their reports are read, is the
#: shared scorer's (tools/bench/score.py LensScorer).
#: The scoring protocol every result records: the pictures a standard decoder shows, scored
#: by the shared scorer, with our encodes timed plain (2026-12-09). A run directory holding
#: results or jobs of the older protocol (our encoder's shown reconstruction) is refused.
SCORING = "decoded-2026-12-09"
VMAF_TOOL = "bin/vmaf"
VMAF_V1_MODEL = "vmaf_v1.0.16_3d0h.json"
XPSNR_SCORER = "vmafx/tools/vmaf"


def shared_scorer():
    """tools/bench/score.py, staged in the run directory (plan.stage), this process's working
    directory: the one module that scores pictures. Looked up there by path (a staged
    worker.py is a link, and Python puts the link's target directory first on sys.path), and
    only to score: `prepare` runs before its packages need to be there."""
    run_dir = str(Path.cwd())
    if run_dir not in sys.path:
        sys.path.insert(0, run_dir)
    import score  # noqa: PLC0415  (the run directory's staged copy)
    return score


def say(line: str) -> None:
    print(line, flush=True)


# --- prepare --------------------------------------------------------------------------

def download(url: str, path: Path) -> None:
    request = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    with urllib.request.urlopen(request, timeout=120) as response, open(path, "wb") as out:
        while chunk := response.read(DOWNLOAD_CHUNK):
            out.write(chunk)


def y4m_to_raw(y4m: Path, raw: Path, frames: int, frame_bytes: int) -> int:
    """The first `frames` frames of an 8-bit 4:2:0 Y4M file as raw I420; returns the count."""
    with open(y4m, "rb") as source, open(raw, "wb") as out:
        header = source.readline().split()
        colour = next((t for t in header if t.startswith(b"C")), b"C420")
        if not colour.startswith(b"C420") or b"p1" in colour:
            raise ValueError(f"{y4m.name}: not 8-bit 4:2:0 ({colour.decode()})")
        written = 0
        while written < frames and (marker := source.readline()):
            if not marker.startswith(b"FRAME"):
                raise ValueError(f"{y4m.name}: bad frame marker at frame {written}")
            frame = source.read(frame_bytes)
            if len(frame) != frame_bytes:
                break
            out.write(frame)
            written += 1
    return written


def prepare_one(source: dict, scratch: Path) -> dict:
    y4m = scratch / f"{source['name']}.y4m"
    download(source["url"], y4m)
    digest_md5, digest_sha = hashlib.md5(), hashlib.sha256()
    with open(y4m, "rb") as f:
        while chunk := f.read(DOWNLOAD_CHUNK):
            digest_md5.update(chunk)
            digest_sha.update(chunk)
    md5 = digest_md5.hexdigest()
    if source["md5"] and md5 != source["md5"]:
        raise ValueError(f"{source['name']}: MD5 {md5} differs from the CTC's {source['md5']}")
    Path(source["raw"]).parent.mkdir(parents=True, exist_ok=True)
    frames = y4m_to_raw(y4m, Path(source["raw"]), source["frames"], source["frame_bytes"])
    y4m.unlink()
    if frames != source["frames"]:
        raise ValueError(f"{source['name']}: {frames} frames, {source['frames']} needed")
    return {"name": source["name"], "url": source["url"], "md5": md5,
            "sha256": digest_sha.hexdigest(), "frames": frames}


def prepare(args: argparse.Namespace) -> None:
    sources = json.loads(Path("sources.json").read_text())
    scratch = Path(args.scratch)
    scratch.mkdir(parents=True, exist_ok=True)
    OUT.mkdir(exist_ok=True)
    records = []
    with ProcessPoolExecutor(max_workers=args.workers) as pool:
        futures = {pool.submit(prepare_one, s, scratch): s["name"] for s in sources}
        for future in as_completed(futures):
            records.append(future.result())
            say(f"source ok {futures[future]}")
    (OUT / "sources.json").write_text(json.dumps(sorted(records, key=lambda r: r["name"]),
                                                 indent=1) + "\n")
    say(f"prepared {len(records)} of {len(sources)} sources")


# --- one job ----------------------------------------------------------------------------

class FrameHasher:
    """Reads raw frames from a pipe, keeps their MD5s and optionally forwards the bytes."""

    def __init__(self, fd: int, frame_bytes: int, forward=None):
        self.fd, self.frame_bytes, self.forward = fd, frame_bytes, forward
        self.digests: list[str] = []
        self.error: str | None = None
        self.thread = threading.Thread(target=self._run, daemon=True)
        self.thread.start()

    def _run(self) -> None:
        pending = bytearray()
        try:
            with os.fdopen(self.fd, "rb", buffering=0) as pipe:
                while chunk := pipe.read(PIPE_CHUNK):
                    pending += chunk
                    while len(pending) >= self.frame_bytes:
                        frame = bytes(pending[:self.frame_bytes])
                        del pending[:self.frame_bytes]
                        self.digests.append(hashlib.md5(frame).hexdigest())
                        if self.forward is not None:
                            self.forward.write(frame)
            if pending:
                self.error = f"partial frame of {len(pending)} bytes"
        except (OSError, ValueError) as error:
            self.error = str(error)

    def join(self) -> list[str]:
        self.thread.join()
        if self.error:
            raise RuntimeError(self.error)
        return self.digests


def fill(argv: list[str], values: dict[str, str]) -> list[str]:
    return [values.get(a, a) for a in argv]


def spawn_with_pipes(argv: list[str], names: list[str]) -> tuple[subprocess.Popen, dict[str, int]]:
    """Start `argv` with each placeholder in `names` replaced by a pipe's write end;
    returns the process and the read ends."""
    ends = {name: os.pipe() for name in names}
    command = fill(argv, {name: f"/dev/fd/{w}" for name, (_, w) in ends.items()})
    process = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                               stderr=subprocess.PIPE, pass_fds=[w for _, w in ends.values()])
    for _, w in ends.values():
        os.close(w)
    return process, {name: r for name, (r, _) in ends.items()}


def finish(process: subprocess.Popen, label: str) -> tuple[float, float]:
    """Wait for `process` (CPU times from wait4); raise with its stderr tail on failure."""
    stderr = process.stderr.read()
    _, status, usage = os.wait4(process.pid, 0)
    process.returncode = os.waitstatus_to_exitcode(status)
    if process.returncode != 0:
        tail = stderr.decode(errors="replace").strip().splitlines()[-STDERR_TAIL_LINES:]
        raise RuntimeError(f"{label} exit {process.returncode}: {' | '.join(tail)}")
    return usage.ru_utime, usage.ru_stime


def payload_bytes(bitstream: Path, container: str) -> tuple[int, int]:
    """(payload bytes, frames in the container; 0 when Annex-B)."""
    data = bitstream.read_bytes()
    if container != "ivf":
        return len(data), 0
    position, total, frames = IVF_FILE_HEADER, 0, 0
    while position < len(data):
        size = int.from_bytes(data[position:position + IVF_SIZE_FIELD], "little")
        total += size
        frames += 1
        position += IVF_FRAME_HEADER + size
    return total, frames


def coded_slots(times: Path, fps: float) -> list[int]:
    """The input frame of each coded picture, from our encoder's `--timestamps-out` file
    (timestamp format v2: a header line, then one time in milliseconds per coded frame)."""
    lines = times.read_text().splitlines()[1:]
    return [round(float(line) * fps / 1000) for line in lines if line.strip()]


class Shown:
    """Writes each decoded picture to `out` once per input frame it is shown at: a picture
    stays on screen until the next coded one (`slots`, the input frame of each coded picture;
    None: every frame coded)."""

    def __init__(self, out, slots: list[int] | None, frames: int):
        if slots is not None and (not slots or slots[0] != 0 or slots != sorted(set(slots))
                                  or slots[-1] >= frames):
            raise RuntimeError(f"coded frames out of order or range: {slots[:8]}...")
        self.out = out
        self.repeats = None if slots is None else \
            [b - a for a, b in zip(slots, [*slots[1:], frames])]
        self.index = 0

    def write(self, frame: bytes) -> None:
        count = 1 if self.repeats is None else self.repeats[self.index]
        self.index += 1
        for _ in range(count):
            self.out.write(frame)


def decode_hashes(argv: list[str], bitstream: str, frame_bytes: int, forward=None) -> list[str]:
    process, reads = spawn_with_pipes(fill(argv, {"{BITSTREAM}": bitstream}), ["{OUT}"])
    hasher = FrameHasher(reads["{OUT}"], frame_bytes, forward)
    finish(process, f"decoder {Path(argv[0]).name}")
    return hasher.join()


def decoder_name(argv: list[str]) -> str:
    return Path(argv[0] if argv[0] != "python3" else argv[3]).name


def conformance_check(job: dict, values: dict[str, str], decoded: dict[str, list[str]]) -> dict:
    """Our encode re-run untimed with `--recon` (`job["conformance"]`): the same bitstream as
    the timed one, and every decoder's pictures equal to its coded pictures."""
    check = Path(f"{job['bitstream']}.check")
    argv = fill(job["conformance"], {**values, "{TIMES}": os.devnull, "{CHECK}": str(check)})
    process, reads = spawn_with_pipes(argv, ["{RECON}"])
    coded = FrameHasher(reads["{RECON}"], job["frame_bytes"])
    finish(process, "conformance encode")
    coded_hashes = coded.join()
    same_stream = check.read_bytes() == Path(job["bitstream"]).read_bytes()
    check.unlink()
    if not same_stream:
        raise RuntimeError("the conformance re-run wrote another bitstream")
    matches = {name: hashes == coded_hashes for name, hashes in decoded.items()}
    if not all(matches.values()):
        raise RuntimeError(f"decoder mismatch {matches}")
    return {"decoders_match": matches, "coded_frames": len(coded_hashes)}


def run_job(job: dict, kbps: float | None) -> dict:
    """One job end to end; returns its result record (raises on any failure)."""
    frame_bytes, frames = job["frame_bytes"], job["frames"]
    source = job["source"]
    fps = job["fps"][0] / job["fps"][1]
    Path(job["bitstream"]).parent.mkdir(parents=True, exist_ok=True)
    times = RESULTS / f"{job['id']}.times"
    times.parent.mkdir(parents=True, exist_ok=True)
    values = {"{TIMES}": str(times), **({"{KBPS}": str(round(kbps))} if kbps else {})}
    record = {"id": job["id"], "target_kbps": round(kbps) if kbps else None,
              "scoring": SCORING}
    started = time.monotonic()
    process = subprocess.Popen(fill(job["encode"], values), stdin=subprocess.DEVNULL,
                               stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    user, system = finish(process, "encoder")
    record["wall_s"] = time.monotonic() - started
    slots = None
    if "{TIMES}" in job["encode"]:
        slots = coded_slots(times, fps)
        times.unlink()
    lens = shared_scorer().LensScorer(
        job.get("metrics", "ctc"), source, job["width"], job["height"], fps,
        RESULTS / job["id"], VMAF_TOOL, VMAF_V1_MODEL,
        XPSNR_SCORER if job.get("xpsnr") else None)
    first, *others = job["decoders"]
    hashes = decode_hashes(first, job["bitstream"], frame_bytes, Shown(lens, slots, frames))
    lens.close()
    expected = frames if slots is None else len(slots)
    if len(hashes) != expected:
        raise RuntimeError(f"decoded {len(hashes)} frames of {expected}")
    record["held_frames"] = frames - len(hashes)
    if job.get("conformance"):
        decoded = {decoder_name(first): hashes,
                   **{decoder_name(d): decode_hashes(d, job["bitstream"], frame_bytes)
                      for d in others}}
        record.update(conformance_check(job, values, decoded))
    payload, container_frames = payload_bytes(Path(job["bitstream"]), job["container"])
    record.update({"user_s": user, "sys_s": system, "bytes": payload,
                   "container_frames": container_frames,
                   "kbps": round(payload * 8 * fps / frames / 1000, 6), **lens.result()})
    if record["scored_frames"] != frames:
        raise RuntimeError(f"scored {record['scored_frames']} frames of {frames}")
    HASHES.joinpath(f"{job['id']}.md5").parent.mkdir(parents=True, exist_ok=True)
    HASHES.joinpath(f"{job['id']}.md5").write_text("\n".join(hashes) + "\n")
    Path(job["bitstream"]).unlink()
    return record


def guarded(job: dict, kbps: float | None) -> tuple[str, str | None]:
    """run_job, writing the result or the failure; returns (id, error or None)."""
    base = RESULTS / job["id"]
    try:
        record = run_job(job, kbps)
    except Exception as error:  # noqa: BLE001 - every failure is recorded and reported
        base.parent.mkdir(parents=True, exist_ok=True)
        Path(f"{base}.failed").write_text(f"{type(error).__name__}: {error}\n")
        Path(job["bitstream"]).unlink(missing_ok=True)
        return job["id"], str(error)[:300]
    Path(f"{base}.json").write_text(json.dumps(record) + "\n")
    Path(f"{base}.failed").unlink(missing_ok=True)
    return job["id"], None


def done(job: dict) -> bool:
    return (RESULTS / f"{job['id']}.json").exists()


def run_batch(jobs: list[dict], workers: int, rates: dict[str, float]) -> int:
    failures = 0
    with ProcessPoolExecutor(max_workers=workers) as pool:
        futures = [pool.submit(guarded, j, rates.get(j.get("rate_of", ""))) for j in jobs]
        for index, future in enumerate(as_completed(futures), 1):
            key, error = future.result()
            failures += error is not None
            say(f"job {index}/{len(jobs)} " + (f"FAILED {key}: {error}" if error else f"ok {key}"))
    return failures


class StaleResult(Exception):
    """A lens result or run directory of the older scoring protocol (not SCORING)."""


def result_files(directory: Path) -> list[Path]:
    """The result records under `directory` (not the scorers' reports)."""
    return sorted(p for p in directory.rglob("*.json")
                  if not p.name.endswith((".vmaf.json", ".xpsnr.json")))


def current_result(path: Path) -> dict:
    """A result record of the current scoring protocol: the one check every reader that
    counts a job as done or takes a number from a result uses (this worker, `ctc stage
    --skip-done`, `ctc local`, `ctc compare`). Raises StaleResult otherwise."""
    record = json.loads(path.read_text())
    if record.get("scoring") != SCORING:
        raise StaleResult(f"{path} was scored by an older protocol (not {SCORING}: our "
                          "encoder's reconstruction): stage a fresh run directory")
    return record


def check_run_dir(run_dir: Path) -> None:
    """Refuse a run directory of the older protocol: a job staged to score our
    reconstruction (`{DISPLAY}`, no decoders) or a result without SCORING."""
    jobs = run_dir / "jobs.json"
    for job in json.loads(jobs.read_text()) if jobs.exists() else []:
        if job["own"] and ("{DISPLAY}" in job["encode"] or not job["decoders"]):
            raise StaleResult(f"{run_dir}: job {job['id']} is staged to score our "
                              "reconstruction (the older protocol): stage a fresh run directory")
    results = run_dir / RESULTS
    for path in result_files(results) if results.is_dir() else []:
        current_result(path)


def run(args: argparse.Namespace) -> None:
    try:
        check_run_dir(Path.cwd())
    except StaleResult as stale:
        raise SystemExit(str(stale)) from None
    jobs = [j for j in json.loads(Path("jobs.json").read_text()) if not done(j)]
    fixed = [j for j in jobs if j["kind"] == "qp"]
    failures = run_batch(fixed, args.workers, {})
    rates = {}
    for job in jobs:
        if job["kind"] == "cbr":
            twin = RESULTS / f"{job['rate_of']}.json"
            if twin.exists():
                rates[job["rate_of"]] = current_result(twin)["kbps"]
    rates.update({j["rate_of"]: j["target_kbps"] for j in jobs if "target_kbps" in j})
    cbr = [j for j in jobs if j["kind"] == "cbr" and j["rate_of"] in rates]
    failures += run_batch(cbr, args.workers, rates)
    for job in jobs:  # a CBR job whose fixed-QP twin neither ran nor was given a rate
        if job["kind"] == "cbr" and job["rate_of"] not in rates:
            failures += 1
            say(f"FAILED {job['id']}: no rate (its fixed-QP twin {job['rate_of']} has no result)")
    say(f"finished: {len(jobs)} jobs, {failures} failed")
    if failures:
        raise SystemExit(1)  # the caller (ctc local, aws_ctc) sees a failed job


def main(argv: list[str]) -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="command", required=True)
    p = sub.add_parser("prepare")
    p.add_argument("--workers", type=int, default=8)
    p.add_argument("--scratch", default="scratch")
    p.set_defaults(handler=prepare)
    r = sub.add_parser("run")
    r.add_argument("--workers", type=int, required=True)
    r.set_defaults(handler=run)
    args = parser.parse_args(argv)
    args.handler(args)


if __name__ == "__main__":
    main(sys.argv[1:])
