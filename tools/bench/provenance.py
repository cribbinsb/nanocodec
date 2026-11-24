"""What exactly a BP-3 report measured: the build identity of every binary, the tools, the
machines and the datasets, from the runs' own records (owner, 2026-11-24: "ABSOLUTELY CRITICAL
that the version used is recorded"). `report.py` puts this block at the top of report.json and
report.txt, and V25 refuses a report whose identity is missing or mixed.

Sources, all written before or while the runs ran (nothing is re-run):
  - each run's `manifest.json`: the tools commit it was staged at, and every binary's SHA-256
    (V2 checked each box's binaries against it);
  - the anchor stores under `~/nanocodec-data/anchors/*/`: `SHA256SUMS` maps a hash to its
    store, `BUILD.json` gives our encoder's commit, version and build, `build-flags.json` each
    reference's source commit, flags, LTO/PGO and the toolchain;
  - the runs' driver logs: the instance types, zones and machine images the boxes ran on;
  - the dataset manifests at the run's tools commit (`git show`), hashed.
"""

from __future__ import annotations

import hashlib
import json
import re
import subprocess
from pathlib import Path

ANCHORS = Path.home() / "nanocodec-data" / "anchors"
REPO = Path(__file__).resolve().parents[2]
#: The reference binaries and the build-flags.json entry that built each.
TOOL_OF_BINARY = {"x264": "x264", "x265": "x265", "SvtAv1EncApp": "svtav1", "aomenc": "libaom",
                  "svc_encoder_rtc": "libaom", "vpxenc": "libvpx", "kvazaar": "kvazaar",
                  "vvencFFapp": "vvenc", "openh264-harness": "openh264"}
OURS = "nanocodec"


class ProvenanceRefusal(RuntimeError):
    """V25: a report's build identity is missing or not one identity."""


def build_index(anchors: Path = ANCHORS) -> dict[str, dict]:
    """SHA-256 -> {store, path} for every binary of every anchor store."""
    index = {}
    for sums in anchors.glob("*/SHA256SUMS*"):
        for line in sums.read_text().splitlines():
            if line.strip():
                digest, path = line.split(maxsplit=1)
                index[digest] = {"store": sums.parent.name, "path": path.strip()}
    return index


def store_records(store: str, anchors: Path = ANCHORS) -> tuple[dict, dict]:
    """(BUILD.json, build-flags.json) of a store ({} where absent)."""
    def load(name: str) -> dict:
        path = anchors / store / name
        return json.loads(path.read_text()) if path.exists() else {}
    return load("BUILD.json"), load("build-flags.json")


def machines(run: Path) -> dict:
    """Instance types, zones and images the run's boxes ran on, from its driver logs."""
    types, zones, images = set(), set(), set()
    for log in run.glob("series/*/*.log"):
        text = log.read_text(errors="replace")
        for instance_type, zone in re.findall(r"launched \S+ \((\S+)\) in (\S+)", text):
            types.add(instance_type)
            zones.add(zone)
        images |= set(re.findall(r"image (ami-[0-9a-f]+)", text))
    return {"types": sorted(types), "zones": sorted(zones),
            "images": sorted(images) or "not recorded (logged from 2026-11-24 16:30)"}


def dataset_manifests(commit: str, inputs: set[str]) -> dict[str, str]:
    """{manifest path: SHA-256} of the dataset manifests at `commit` that hold the runs' clips."""
    listing = subprocess.run(["git", "-C", str(REPO), "ls-tree", "--name-only", commit,
                              "eval/clipset/"], capture_output=True, text=True).stdout.split()
    found = {}
    for path in (p for p in listing if p.endswith(".manifest.json")):
        text = subprocess.run(["git", "-C", str(REPO), "show", f"{commit}:{path}"],
                              capture_output=True).stdout
        try:
            names = {c["name"] for c in json.loads(text)["clips"]}
        except (ValueError, KeyError, TypeError):
            continue
        if names & inputs:
            found[path] = hashlib.sha256(text).hexdigest()
    return found


def provenance(runs: list[Path], timing_runs: list[Path] = (),
               anchors: Path | None = None) -> dict:
    """The report's provenance block; V25 refuses a missing or mixed identity."""
    anchors = anchors or ANCHORS
    manifests = {str(r): json.loads((r / "manifest.json").read_text())
                 for r in [*runs, *timing_runs]}
    used, inputs = set(), set()
    for run in [*runs, *timing_runs]:
        for job in json.loads((run / "jobs.json").read_text()):
            used.add(Path(job["argv"][0].replace("{BIN}/", "")).name)
            inputs.add(job["input"])
    binaries: dict[str, str] = {}
    for run, manifest in manifests.items():
        if not manifest.get("binaries") or not manifest.get("procedure_commit"):
            raise ProvenanceRefusal(f"V25: {run} records no binaries or tools commit")
        for name, digest in manifest["binaries"].items():
            if binaries.setdefault(name, digest) != digest:
                raise ProvenanceRefusal(f"V25: {name} differs between the runs "
                                        f"({binaries[name][:12]} and {digest[:12]} in {run})")
    index = build_index(anchors)
    encoders = {}
    for name in sorted(used & set(binaries)):
        where = index.get(binaries[name])
        if where is None:
            raise ProvenanceRefusal(f"V25: {name} ({binaries[name][:12]}) has no build record "
                                    "in any anchor store")
        build, flags = store_records(where["store"], anchors)
        entry = {"sha256": binaries[name], "store": where["store"]}
        if name == OURS:
            if not build.get(OURS, {}).get("commit"):
                raise ProvenanceRefusal(f"V25: store {where['store']} records no commit for "
                                        "our encoder")
            entry.update(build[OURS])
        else:
            tool = flags.get("tools", {}).get(TOOL_OF_BINARY.get(name, name))
            if not tool or not tool.get("commit"):
                raise ProvenanceRefusal(f"V25: {name} has no source commit in "
                                        f"{where['store']}/build-flags.json")
            entry.update({k: tool[k] for k in ("commit", "ref", "lto", "pgo", "compile_flags")
                          if k in tool})
        entry["toolchain"] = flags.get("compiler", {})
        entry["profile"] = flags.get("profile")
        encoders[name] = entry
    other = {name: {"sha256": digest, **index.get(digest, {"store": "not in an anchor store"})}
             for name, digest in sorted(binaries.items()) if name not in encoders}
    commits = {run: m["procedure_commit"] for run, m in manifests.items()}
    first_commit = next(iter(commits.values()))
    return {"encoders": encoders, "other_binaries": other, "tools_commits": commits,
            "machines": {run: machines(Path(run)) for run in commits},
            "datasets": dataset_manifests(first_commit, inputs),
            "quality_runs": [str(r) for r in runs], "timing_runs": [str(r) for r in timing_runs]}


def text(block: dict) -> list[str]:
    """The provenance block as the report's first lines."""
    ours = block["encoders"].get(OURS, {})
    lines = [f"PROVENANCE: ours {ours.get('version', '?')} ({ours.get('build', '?')}), "
             f"sha256 {ours.get('sha256', '?')[:16]}"]
    for name, e in block["encoders"].items():
        if name != OURS:
            lines.append(f"  {name}: {e.get('ref', '')} commit {e['commit'][:12]}, LTO "
                         f"{e.get('lto')}, PGO {e.get('pgo')}, {e.get('toolchain', {}).get('cc', '?')}")
    lines.append("  tools commits: " + ", ".join(sorted({c[:12] for c in
                                                        block["tools_commits"].values()})))
    types = sorted({t for m in block["machines"].values() for t in m["types"]})
    lines.append(f"  machines: {', '.join(types)}; datasets: " + ", ".join(
        f"{Path(p).name} {h[:12]}" for p, h in block["datasets"].items()))
    return lines
