#!/usr/bin/env python3
"""Rebuild rated clips for the NEXT benchmark measurement with the verified clip builder (owner,
2026-12-05: "leave current results, fix for next measure"; docs/analysis/clip-repeat-audit-
2026-12-05.md, sealed log 35). A release-preparation tool: it runs only with the release switch
(nceval.sealing.RELEASE_ENV=1, set by hand), reads manifests and sources, codes nothing with our
encoder and reads no result.

    NC_RELEASE_MEASURE=1 python3 eval/clipset/rated_rebuild.py [--dry-run] MANIFEST VERSION NAME...
    NC_RELEASE_MEASURE=1 python3 eval/clipset/rated_rebuild.py --refresh-rates VERSIONED_MANIFEST

`--dry-run` writes nothing: per clip, its rated rate and frames, its source's real rate (frames
over duration, build_pool.probe), the rate and source interval a rebuild would take, and whether
the rated rate is off the real one by over build_pool.RATE_TOLERANCE; and the paths a run would
write (refused if they exist).

For each named clip: the same source, the same start and the same number of frames, taken one for
one at the source's real rate by eval/clipset/build_pool.py's builder (BUILD_RECIPE: source-time
cut, no frame duplicated or dropped, refused otherwise), at the clip's rated size; then its first
frames decoded by the pinned clip decoder into the raw store the benchmark codes. It writes:

  - clips/bench_raw/<set>-<VERSION>/<name>.mp4 and .yuv.zst for each rebuilt clip, and a link to
    the current raw clip for every other one (nothing the published runs used is overwritten);
  - eval/clipset/<manifest stem minus "-bp4">-<VERSION>.manifest.json: the manifest with each
    rebuilt clip's new fields (frames, fps, stored, decoded_sha256, source interval, repeat
    shares, `build` = the builder-verified marker) and its BP-4 fields under `bp4_build`; every
    other clip marked `build` = "BP-4 build". Written last, in one step: from then on the seal
    (nceval.benchwindows.manifest_names) refuses dev material from the rebuilt cuts too.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
sys.path[:0] = [str(HERE), str(REPO / "eval")]
import build_pool  # noqa: E402
from nceval import sealing, sourcetime  # noqa: E402
from nceval.clipframes import clip_decoder, decoder_environment  # noqa: E402

DATA = Path.home() / "nanocodec-data"
#: Each rated manifest's current raw store (what the BP-4 measurement coded).
RAW_STORES = {"heldout_2026-11-23b-bp4": "bp4-ours", "vc1k_2026-11-18-bp4": "bp4-vc1k"}


def decode(mp4: Path, out: Path, w: int, h: int, frames: int) -> str:
    """The first `frames` frames by the pinned clip decoder, zstd-stored; their SHA-256."""
    size = w * h * 3 // 2
    raw = subprocess.run([str(clip_decoder()), "-nostdin", "-v", "error", "-threads", "1",
                          "-i", str(mp4), "-map", "0:v:0", "-frames:v", str(frames),
                          "-f", "rawvideo",
                          "-pix_fmt", "yuv420p", "pipe:1"], capture_output=True, check=True,
                         env=decoder_environment()).stdout
    if len(raw) != size * frames:
        raise SystemExit(f"{mp4}: decoded {len(raw) // size} frames, not {frames}")
    subprocess.run(["zstd", "-q", "-o", str(out)], input=raw, check=True)
    return hashlib.sha256(raw).hexdigest()


def rebuild(clip: dict, out_dir: Path, staging: Path) -> dict:
    job = {"name": clip["name"], "source": clip["source"], "start": float(clip["start"]),
           "exact_frames": int(clip["frames"]), "content_class": clip.get("content_class") or "",
           "form": "camera", "max_height": int(clip["height"]),
           "family": clip.get("family") or clip["source"]}
    built = build_pool.encode({**job, "recipe": build_pool.BUILD_RECIPE}, staging, {})
    if built is None:
        raise SystemExit(f"{clip['name']}: the builder excluded the window")
    entry, staged = built
    if (entry["width"], entry["height"]) != (clip["width"], clip["height"]):
        raise SystemExit(f"{clip['name']}: built {entry['width']}x{entry['height']}, rated "
                         f"{clip['width']}x{clip['height']}")
    mp4 = out_dir / f"{clip['name']}.mp4"
    staged.replace(mp4)
    decoded = decode(mp4, out_dir / f"{clip['name']}.yuv.zst", clip["width"], clip["height"],
                     int(clip["frames"]))
    return {**clip, "fps": entry["fps"], "frames": entry["frames"],
            **bitrates(entry["stored_kbps"], clip),
            "frames_available": entry["frames"], "stored": str(mp4),
            "sha256": entry["sha256"], "decoded_sha256": decoded,
            "source_first": entry["source_first"], "source_last": entry["source_last"],
            "source_end": entry["source_end"], "repeat_share": entry["repeat_share"],
            "source_repeat_share": entry["source_repeat_share"],
            "build": f"builder-verified: eval/clipset/build_pool.py {build_pool.BUILD_RECIPE}",
            "bp4_build": {k: clip.get(k) for k in BP4_FIELDS}}


#: The BP-4 build's fields a rebuilt row replaces, kept under its `bp4_build`.
BP4_FIELDS = ("fps", "frames", "stored", "sha256", "decoded_sha256", "frames_available",
              "stored_kbps", "source_kbps")


def bitrates(stored_kbps: float, bp4: dict) -> dict:
    """A rebuilt clip's rates as the builder records them (Astra's review of the manifests): its
    stored bitrate, and its source rate capped at it (build_pool.encode), keeping the BP-4
    row's stricter original-source limit."""
    stored = round(stored_kbps, 1)
    limit = bp4.get("source_kbps")
    return {"stored_kbps": stored,
            "source_kbps": round(min(stored, float(limit)), 1) if limit else stored}


def refresh_rates(manifest: Path, write: bool = True) -> list[tuple[str, dict, dict]]:
    """Rewrite a versioned manifest's rebuilt rows' rates from their stored files (the builder's
    arithmetic at the source's exact real rate), in one step; (name, old, new) per row. For a
    manifest written before the rates were carried (2026-12-05), whose rows still hold the BP-4
    rates. With `write` False (a dry run) the manifest is left as it is."""
    data = json.loads(manifest.read_text())
    changes = []
    for row in data["clips"]:
        if "bp4_build" not in row:
            continue
        bp4 = row["bp4_build"]
        old = {k: row.get(k) for k in ("stored_kbps", "source_kbps")}
        for k, v in old.items():
            bp4.setdefault(k, v)
        source = build_pool.probe(row["source"])["fps"]
        fps = source / (2 if source > build_pool.MAX_FPS * (1 + build_pool.RATE_TOLERANCE) else 1)
        if round(fps, 3) != row["fps"]:
            raise SystemExit(f"{row['name']}: the source's rate {fps:.3f} is not the row's "
                             f"{row['fps']}")
        row.update(bitrates(build_pool.stored_rate(Path(row["stored"]), row["frames"], fps), bp4))
        changes.append((row["name"], old, {k: row[k] for k in old}))
    if not write:
        return changes
    fresh = manifest.with_name(manifest.name + ".new")
    fresh.write_text(json.dumps(data, indent=1) + "\n")
    fresh.replace(manifest)
    return changes


def plan(clip: dict) -> dict:
    """What a rebuild of `clip` would take, read from its source's frame times only."""
    source = build_pool.probe(clip["source"])
    step = 2 if source["fps"] > build_pool.MAX_FPS * (1 + build_pool.RATE_TOLERANCE) else 1
    fps = source["fps"] / step
    first, _, end = sourcetime.taken_interval(sourcetime.frame_times(clip["source"]),
                                              float(clip["start"]), int(clip["frames"]), step)
    rated = float(clip["fps"])
    return {"name": clip["name"], "rated_fps": rated, "frames": int(clip["frames"]),
            "source_fps": round(source["fps"], 3), "fps": round(fps, 3), "halved": step == 2,
            "source_first": round(first, 6), "source_end": round(end, 6),
            "off_rate": abs(rated - fps) > build_pool.RATE_TOLERANCE * fps}


def outputs(manifest: Path, version: str) -> tuple[Path, Path]:
    """The raw clip directory and the manifest a run writes."""
    stem = manifest.name.removesuffix(".manifest.json").removesuffix("-bp4")
    return (DATA / "clips" / "bench_raw" / f"{stem}-{version}",
            manifest.with_name(f"{stem}-{version}.manifest.json"))


def main(argv: list[str] | None = None) -> int:
    p = argparse.ArgumentParser(description=__doc__,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--dry-run", action="store_true", help="write nothing; print the plan")
    p.add_argument("--refresh-rates", action="store_true",
                   help="MANIFEST is a versioned manifest: rewrite its rebuilt rows' stored and "
                   "source rates from their stored files (no VERSION or NAME)")
    p.add_argument("manifest", type=Path)
    p.add_argument("version", nargs="?")
    p.add_argument("names", nargs="*")
    a = p.parse_args(argv)
    if not sealing.release_measurement():
        raise SystemExit(f"refused: a rated set is rebuilt only with {sealing.RELEASE_ENV}=1 "
                         f"set by hand (nceval.sealing)")
    if a.refresh_rates:
        for name, old, new in refresh_rates(a.manifest, write=not a.dry_run):
            print(f"{name}: {old} -> {new}")
        if a.dry_run:
            print(f"dry run: {a.manifest} not written")
        return 0
    if not (a.version and a.names):
        p.error("VERSION and at least one NAME are required")
    data = json.loads(a.manifest.read_text())
    stem = a.manifest.name.removesuffix(".manifest.json")
    clips = {c["name"]: c for c in data["clips"]}
    unknown = sorted(set(a.names) - set(clips))
    if unknown:
        raise SystemExit(f"not in {a.manifest.name}: {unknown}")
    out_dir, target = outputs(a.manifest, a.version)
    exists = [str(x) for x in (out_dir, target) if x.exists()]
    if exists:
        raise SystemExit(f"refused: {exists} exist (nothing is overwritten)")
    if a.dry_run:
        for name in a.names:
            r = plan(clips[name])
            print(f"{name}: rated {r['frames']} frames at {r['rated_fps']} fps; source "
                  f"{r['source_fps']} fps{' (halved)' if r['halved'] else ''} -> "
                  f"{r['frames']} at {r['fps']}, source {r['source_first']}-{r['source_end']} s"
                  f"{'; OFF RATE' if r['off_rate'] else ''}", flush=True)
        print(f"dry run: would write {out_dir} and {target}")
        return 0
    out_dir.mkdir(parents=True)
    staging = out_dir / ".staging"
    staging.mkdir()
    rebuilt = {}
    for name in a.names:
        rebuilt[name] = rebuild(clips[name], out_dir, staging)
        r = rebuilt[name]
        print(f"{name}: {r['bp4_build']['frames']} frames at {r['bp4_build']['fps']} fps -> "
              f"{r['frames']} at {r['fps']}; repeats {r['repeat_share']:.3f} (source "
              f"{r['source_repeat_share']:.3f})", flush=True)
    staging.rmdir()
    current = DATA / "clips" / "bench_raw" / RAW_STORES[stem]
    for name in clips:
        if name not in rebuilt:
            os.symlink((current / f"{name}.yuv.zst").resolve(), out_dir / f"{name}.yuv.zst")
    new = {**{k: v for k, v in data.items() if k != "clips"},
           "_comment_revision": f"{a.version}: the BP-4 set with {len(rebuilt)} clips rebuilt "
                               f"frame for frame by the verified clip builder (sealed log 35; "
                               f"docs/analysis/clip-repeat-audit-2026-12-05.md); every other "
                               f"clip is the BP-4 build. Raw clips: {out_dir}",
           "clips": [rebuilt.get(n) or {**c, "build": "BP-4 build"} for n, c in clips.items()]}
    # written last and in one step: the seal (nceval.benchwindows.manifest_names) reads every
    # versioned manifest it finds, so the rebuilt cuts are sealed the moment it exists
    fresh = target.with_name(target.name + ".new")
    fresh.write_text(json.dumps(new, indent=1) + "\n")
    fresh.replace(target)
    print(f"wrote {target} and {out_dir}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
