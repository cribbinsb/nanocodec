#!/usr/bin/env python3
"""Build the timed reference encoders on a rented box and A/B them against the old ones.

    python3 tools/dev/aws_reference_builds.py graviton [--instance-type c8g.4xlarge]
    python3 tools/dev/aws_reference_builds.py ab --new DIR --old DIR
        [--instance-type c8a.large]
    common: [--clip handheld_mot17_10] [--kbps 600] [--frames 60] [--repeats 3]
        [--only F,...] [--variant FAMILY+SUFFIX=OPTIONS] [--budget 8] [--dry-run]

`graviton` builds tools/anchors/build_anchors.sh --opt natively on a Graviton box (the
x86_64 build runs on the build box through nc-remote): x265 with its SVE/SVE2 kernels,
every encoder with its own LTO and PGO (docs/PROCEDURES.md "Reference builds"). It
installs the result in nceval.config.REFERENCE_BUILDS["graviton"] and then, on the same
box, runs tools/anchors/reference_ab.py against the old arm64 references (the Jetson's
builds, reference_bin("jetson")). `ab` runs only reference_ab.py (default: a Zen 5
timing box, the x86_64 build). Both A/Bs use one chart timing clip (aws_timing's cached cut) and the
timing plan's own command lines (docs/results/bd-vs-speed-plan.json); results land in
--out (default WORK_DIR/refbuild-<kind>-<stamp>). Instances, budget and clean-up:
tools/dev/aws_session.py.
"""

from __future__ import annotations

import argparse
import datetime
import json
import os
import shlex
import shutil
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(1, str(Path(__file__).resolve().parents[2] / "eval"))
import aws_timing  # noqa: E402
from aws_session import WORK_DIR, Session, SessionSpec, say  # noqa: E402
from nceval.config import REFERENCE_BUILDS, reference_bin  # noqa: E402

REPO = Path(__file__).resolve().parents[2]
DATA = Path.home() / "nanocodec-data"
PGO_CLIPS_ZST = DATA / "release/pgo-clips-2026-11-23-zst"
#: Build packages on the stock Ubuntu image (nasm only matters on x86).
PACKAGES = "build-essential cmake nasm git zstd python3"
REMOTE = "refbuild"
BUILD_MINUTES = 75
AB_MINUTES = 30
#: Parallel compile jobs on the build box size (c8g.4xlarge: 16 vCPUs).
BUILD_JOBS = 16
#: The A/B's timed core: the second (aws_timing's one-system-core rule on a .large).
TIMED_CPU = "1"
#: The references timed before the opt builds, per AMI architecture: the plain x86_64
#: build and the Jetson's arm64 build.
PLAIN_TOOLS = {"amd64": DATA / "anchors/x86_64/bin", "arm64": reference_bin("jetson")}
#: The encoders the opt build installs (build_anchors.sh tool names, in build order).
TOOLS = ("openh264", "harness", "x264", "x265", "svtav1", "libaom", "libvpx", "vvenc", "avm")


def stage(stage_dir: Path, clip: str, old: Path, new: Path | None, build: bool) -> None:
    """Everything the box needs, as symlinks (Session.upload follows them)."""
    stage_dir.mkdir(parents=True)
    zst = aws_timing.CLIP_CACHE / f"{clip}-s0-150f.yuv.zst"
    if not zst.is_file():
        raise SystemExit(f"no cached timing cut {zst} (aws_timing caches it)")
    (stage_dir / "clip.yuv.zst").symlink_to(zst)
    from nceval.chart_timing import load_plan
    (stage_dir / "plan.json").write_text(json.dumps(load_plan(aws_timing.PLAN_FILE)) + "\n")
    (stage_dir / "reference_ab.py").symlink_to(REPO / "tools/anchors/reference_ab.py")
    (stage_dir / "old").symlink_to(old)
    if new:
        (stage_dir / "new").symlink_to(new)
    if build:
        (stage_dir / "anchors").symlink_to(REPO / "tools/anchors")
        (stage_dir / "openh264-harness").symlink_to(REPO / "tools/openh264-harness")
        (stage_dir / "pgo-clips-zst").symlink_to(PGO_CLIPS_ZST)


def build_command(prefix: str) -> str:
    """Unpack the PGO clips, then build_anchors.sh --opt into `prefix` on the box."""
    return (f"set -eo pipefail; cd ~/{REMOTE}; "
            f"sudo DEBIAN_FRONTEND=noninteractive apt-get -qq update && "
            f"sudo DEBIAN_FRONTEND=noninteractive apt-get -qq install -y {PACKAGES} >/dev/null; "
            f"mkdir -p tools pgo-clips && rm -rf tools/anchors tools/openh264-harness && "
            f"cp -rL anchors tools/anchors && cp -rL openh264-harness tools/openh264-harness; "
            f"for c in pgo-clips-zst/*.yuv.zst; do "
            f"zstd -d -q -f $c -o pgo-clips/$(basename $c .zst); done; "
            f"gcc --version | head -1; "
            f"bash tools/anchors/build_anchors.sh --opt --jobs {BUILD_JOBS} --prefix {prefix} "
            f"--pgo-clips ~/{REMOTE}/pgo-clips {' '.join(TOOLS)}; "
            f"mkdir -p out/install && cp -r {prefix}/bin {prefix}/share {prefix}/build-flags.json "
            f"out/install/ && cp -r {prefix}/build/logs out/install/logs")


def ab_command(clip: str, kbps: int, new: str, frames: int, repeats: int,
               extra: str = "") -> str:
    return (f"set -eo pipefail; cd ~/{REMOTE}; "
            f"command -v zstd >/dev/null || {{ sudo DEBIAN_FRONTEND=noninteractive apt-get -qq "
            f"update && sudo DEBIAN_FRONTEND=noninteractive apt-get -qq install -y zstd "
            f">/dev/null; }}; zstd -d -q -f clip.yuv.zst -o clip.yuv; "
            f"grep -m1 -E '^(flags|Features)' /proc/cpuinfo; "
            f"mkdir -p out; "
            f"python3 -I reference_ab.py --plan plan.json --clip {clip}@{kbps} --yuv clip.yuv "
            f"--old ~/{REMOTE}/old --new {new} --frames {frames} --repeats {repeats} "
            f"--cpu {TIMED_CPU} --out out/ab.json {extra}")


def ab_options(args: argparse.Namespace) -> str:
    """reference_ab.py's selection options, shell-quoted."""
    words = [*(["--only", args.only] if args.only else []),
             *(w for v in args.variant for w in ("--variant", v))]
    return shlex.join(words)


def main(argv: list[str]) -> None:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("kind", choices=("graviton", "ab"))
    parser.add_argument("--instance-type")
    parser.add_argument("--old", type=Path, help="the old reference binaries (default PLAIN_TOOLS)")
    parser.add_argument("--new", type=Path, help="ab: the new reference binaries")
    parser.add_argument("--clip", default="handheld_mot17_10")
    parser.add_argument("--kbps", type=int, default=600, help="the plan's rung to code")
    parser.add_argument("--frames", type=int, default=60)
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--region", help="default: aws_timing.INSTANCES' region, else eu-west-1")
    parser.add_argument("--budget", type=float, default=8.0)
    parser.add_argument("--lifetime", type=int, default=120)
    parser.add_argument("--out", type=Path)
    parser.add_argument("--only", help="reference_ab.py --only")
    parser.add_argument("--variant", action="append", default=[], help="reference_ab.py --variant")
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args(argv)
    build = args.kind == "graviton"
    instance = args.instance_type or ("c8g.4xlarge" if build else aws_timing.TIMING_MACHINE)
    arch = "arm64" if instance.startswith(("c8g", "c7g", "m8g", "c6g")) else "amd64"
    old = args.old or PLAIN_TOOLS[arch]
    if not build and not args.new:
        raise SystemExit("ab needs --new")
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%d-%H%M%S")
    out = args.out or WORK_DIR / f"refbuild-{args.kind}-{stamp}"
    stage_dir = WORK_DIR / f"stage-refbuild-{stamp}-{os.getpid()}"
    stage(stage_dir, args.clip, old, None if build else args.new, build)
    prefix = f"~/{REMOTE}/prefix"
    jobs = ([("build", build_command(prefix), BUILD_MINUTES)] if build else []) + [
        ("ab", ab_command(args.clip, args.kbps, f"{prefix}/bin" if build else f"~/{REMOTE}/new",
                          args.frames, args.repeats, ab_options(args)), AB_MINUTES)]
    try:
        if args.dry_run:
            for name, command, minutes in jobs:
                print(f"{name} ({minutes} min): {command}")
            return
        region = args.region or aws_timing.INSTANCES.get(instance, ("eu-west-1", arch))[0]
        spec = SessionSpec(region=region, instance_type=instance, arch=arch,
                           purpose=f"reference builds {args.kind}", root_gb=30,
                           lifetime_minutes=args.lifetime, budget_usd=args.budget,
                           on_demand=not build)
        with Session(spec) as session:
            session.upload(stage_dir, f"~/{REMOTE}")
            try:
                for name, command, minutes in jobs:
                    say(f"remote: {name}")
                    session.run_detached(command, f"~/{REMOTE}/{name}.log", minutes,
                                         stall_minutes=minutes)
            finally:
                session.ssh(f"mkdir -p ~/{REMOTE}/out && cp ~/{REMOTE}/*.log ~/{REMOTE}/out/",
                            check=False)
                session.download(f"~/{REMOTE}/out", out)
    finally:
        shutil.rmtree(stage_dir)
    if build and (out / "install/bin").is_dir():
        install(out / "install", DATA / REFERENCE_BUILDS["graviton"])
    say(f"results in {out}")
    subprocess.run(["cat", str(out / "ab.log")], check=False)


def install(built: Path, prefix: Path) -> None:
    """The downloaded build into its kept prefix (files replaced, nothing removed)."""
    for name in ("bin", "share"):
        shutil.copytree(built / name, prefix / name, dirs_exist_ok=True)
    shutil.copytree(built / "logs", prefix / "build/logs", dirs_exist_ok=True)
    shutil.copy2(built / "build-flags.json", prefix / "build-flags.json")
    say(f"installed in {prefix}")


if __name__ == "__main__":
    main(sys.argv[1:])
