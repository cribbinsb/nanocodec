#!/usr/bin/env python3
"""Make one nanocodec release: version, PGO builds, crates, GitHub, mirror and site.

    python3 tools/release/release.py VERSION [--commit SHA] [--from STAGE] [--only STAGE]
        [--pipe-clean] [--real [--yes-publish]]

Day-to-day builds stay plain release builds; only a published version gets
profile-guided (PGO) builds (docs/PROCEDURES.md "Release"). The published results come
from the benchmark reports (tools/bench/preview.py writes web/results/data), not from
this script. The stages, each resumable (a finished stage is recorded in the release's
state file and skipped; `--from` redoes one and those after it) and idempotent;
independent ones run side by side (STAGE_NEEDS: crates and github beside each other):

  commit   The release commit: the newest commit of the integration branch whose
           streams passed `land.sh --verify` (run/verified-history, the verified-head
           files, the verify logs), or --commit, which must have; the tests part is
           reported but never blocks a release (owner, 2026-12-01).
           In its own worktree: the workspace version bumped, the lockfile and
           the crate README's dependency line with it, and a CHANGELOG section
           drafted from the commit subjects since the last release for a human
           to edit. One commit on top ("release X.Y.Z: ..."), whose diff may touch
           only those files, so the verified code is exactly what ships.
           --real: the draft must have been edited (its marker line removed)
           before the commit is made; branch release/vX.Y.Z and tag vX.Y.Z on
           it, and the same commit cherry-picked and landed on the integration
           branch by land.sh, so the main line carries the version and CHANGELOG.
  pgo      PGO builds of that commit, cached by commit: x86_64 on the remote build
           box (nc-remote), aarch64 on the Jetson (its own toolchain), each the CLI
           plus the C API's static and shared libraries, trained on public
           clips (TRAINING_CLIPS: never a benchmark dataset's) and built
           beside a plain release build of the same commit. Every shipped
           preset of every codec must code byte-identical streams in both
           (tools/dev/preset_identity.py: on the PC for x86, on the board for
           aarch64), and the Jetson's PGO-over-plain cycles on one preset are
           recorded (tools/dev/jperf.py). `--aarch64-on aws` builds and checks
           aarch64 on a rented Graviton spot box instead (for when the Jetson is
           busy timing; no cycle count there). WASM stays a plain build: PGO needs
           the profile run on the target, and the browser module is built by
           tools/web/build.sh as before.
  crates   tools/release/publish_crates.sh at the release commit: its dry run
           (every crate packaged and built, on the build box) unless
           --yes-publish. crates.io carries source, so PGO never reaches crate
           users (the CHANGELOG draft and the crate README say so).
  github   The GitHub release's files: per architecture a tarball of the PGO CLI,
           libnanocodec.a, libnanocodec.so and nanocodec.h, SHA256SUMS, the
           release notes (the CHANGELOG section) and the `gh release create`
           command. The tag goes on a public commit: the release commit's tree
           minus the internal docs (publish_public.py's filter), parented on
           the public head and reachable from the tag alone. Executed only
           with --yes-publish.
  publish  --real: the mirror (overnight ref, mirror.py, publish_public.py) and the
           site, web/ with the results pages (tools/web/publish.sh from its own worktree). Dry run:
           publish_public.py --dry-run.

Modes. The default is a dry run: every stage does its work in this release's
own directory (RELEASE_ROOT/vX.Y.Z-dry) and worktree, and nothing outside them
changes: no tag, branch, landing, upload or push.
`--pipe-clean` trains PGO on one codec, to prove the plumbing quickly. `--real` makes
the release (tag, landing, mirror, site); `--yes-publish`, which only the owner gives, per release,
uploads (crates.io, the GitHub release and its tag). A published crate
version can never be removed.
"""

from __future__ import annotations

import argparse
import datetime
import hashlib
import importlib.util
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import tarfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
DATA = Path.home() / "nanocodec-data"
RELEASE_ROOT = DATA / "release"
#: PGO builds by release commit (BUILDS/<commit8>[-pipeclean]/<arch>/).
BUILDS = RELEASE_ROOT / "builds"
WORKTREES = DATA / "worktrees"
INTEGRATION = "main"
RUN = DATA / "run"
VERIFY_HISTORY = RUN / "verified-history"
VERIFY_HEADS = {"streams": RUN / "verified-streams-head", "tests": RUN / "verified-head"}
VERIFY_LOGS = RUN / "land-logs"
VERIFIED_LINE = re.compile(r"^== (streams|tests) verified: \S+ ([0-9a-f]{7,40})$")
NC_REMOTE = DATA / "bin" / "nc-remote"
#: A release stage's build-box job plan (nceval.launch): 4 release jobs to 2026-11-28 took
#: 24-32 min.
RELEASE_REMOTE_PLAN = ("--expect-minutes", "35", "--justify",
                       "a release stage: the published build and its checks, once per release")
CARGO = Path.home() / ".cargo" / "bin" / "cargo"
MEMORY_SCOPE = ["systemd-run", "--user", "--scope", "-q", "-p", "MemoryMax=8G",
                "-p", "MemorySwapMax=0"]
#: The coordinator's public-mirror tools (outside the repo: they hold its push rules).
OVERNIGHT = DATA / "work" / "overnight"
PUBLISH_PUBLIC = OVERNIGHT / "publish_public.py"
DEMO_PUBLISH_TREE = WORKTREES / "demo-publish"
PUBLIC_REF = "refs/heads/public"
#: The demo site and results pages are published from this worktree (PROCEDURES "Publishing").

STAGES = ("commit", "pgo", "crates", "github", "publish")
#: The stages each stage waits for; the others run side by side (owner, 2026-11-18:
#: independent stages in parallel). crates and github need the PGO builds checked (and
#: github the binaries).
STAGE_NEEDS = {"commit": (), "pgo": ("commit",), "crates": ("pgo",), "github": ("pgo",),
               "publish": ("crates", "github")}
#: A real release's expected wall time per stage, minutes, from 0.3.0 (2026-11-18): the
#: commit with its landing; both PGO builds side by side (x86 23.5 on the build box,
#: aarch64 30.7 on the Jetson) and their identity checks; the crates' dry run (2.2 cold;
#: the upload, --yes-publish, took 11.1); the GitHub files; the mirror and site.
STAGE_MINUTES = {"commit": 2, "pgo": 34, "crates": 3, "github": 1, "publish": 6}
CRATES_UPLOAD_MINUTES = 11
#: A release refuses to start when its stages are expected to take longer (owner,
#: 2026-11-18), unless --over-budget.
MAX_RELEASE_MINUTES = 90
SHORT = 8

# --- the release commit -------------------------------------------------------------------

#: The only files the release commit may change.
RELEASE_FILES = ("Cargo.toml", "Cargo.lock", "CHANGELOG.md", "crates/nanocodec/README.md")
CRATE_README = "crates/nanocodec/README.md"
DRAFT_MARKER = ("<!-- release.py draft: rewrite this section for users, then delete this "
                "line (a real release refuses to commit while it is here) -->")
RELEASE_SUBJECT = re.compile(r"^release (\d+\.\d+\.\d+)\b")
#: Commit-subject areas that are internal work, counted in the draft instead of listed.
INTERNAL_AREAS = {"docs", "eval", "tools", "ci", "record", "claude.md", "procedures",
                  "status", "readme", "land.sh", "web", "coordinator", "other"}
SPEED_NOTE = (
    "- **Speed figures.** The results site times profile-guided (PGO) builds, like this "
    "release's command-line tool and C API attached to the GitHub release (x86_64 and "
    "aarch64). crates.io carries source: a crate built by cargo is a "
    "plain release build, which took 1.4-3.2 % more CPU on x86 than PGO (AV1, HEVC and H.264 "
    "Faster, 2026-11-11). The browser (WASM) module is a plain build.")

# --- PGO ----------------------------------------------------------------------------------

#: The PGO training cuts: public-domain camera footage (NASA, NOAA) from collections no
#: dataset, tuning set or CTC class uses, so the timed content never shaped the profile
#: (eval/tests/test_content_id.py checks it). Since 2026-12-01 (owner question "do we use
#: the right training for PGO?"): eight 150-frame cuts at the benchmark's sizes (1080p, 720p,
#: 360p), each coded by every shipped preset with the benchmark record's CBR command at its
#: ladder rung (tools/anchors/pgo_train.py --set), in place of four 720p cuts of which 20
#: frames were coded at 600 kbps without the record's flags; measured on held-out clips (PC,
#: 5950X): -0.72 % CPU [-1.18, -0.25] over 12 rungs, streams identical (docs/PROCEDURES.md
#: "PGO training"). The set's manifest names each source, start, size, rung and SHA-256; the
#: cuts are kept on this PC, the build box and the Jetson only, never redistributed.
TRAINING_SET = REPO / "eval/clipset/pgo_training_2026-12-01.json"
TRAINING = json.loads(TRAINING_SET.read_text())
TRAINING_CLIPS = tuple(clip["name"] for clip in TRAINING["clips"])
TRAIN_FRAMES = TRAINING["frames"]
#: The pipe-clean trains on one codec's presets (the build covers every codec still).
PIPE_CLEAN_CODECS = "av1"
TRAIN_DIR = RELEASE_ROOT / TRAINING["name"].replace("pgo_training_", "pgo-clips-")
#: The same cuts zstd-compressed for the build box (nc-remote never syncs *.yuv files).
TRAIN_ZST_DIR = TRAIN_DIR.with_name(TRAIN_DIR.name + "-zst")
#: The x86 build: a job on the remote build box, its outputs fetched into the worktree.
REMOTE_JOB = "release-pgo"
REMOTE_OUT = "remote-out/release"
#: The Jetson build: sources unpacked per commit, its own persistent targets.
JETSON_ROOT = "nanocodec-data/release-build"
JETSON_TARGETS = "nanocodec-data/targets/release"
JETSON_JOBS = 4
JETSON_IDENTITY_CLIPS = "~/nanocodec-data/clips/quick"
JETSON_BUILD = "~/nanocodec-data/jetson-build.sh"
#: tomli for the board's Python 3.10, which has no tomllib (nceval.fairness reads the record
#: for the PGO training): `pip3 install --target ~/nanocodec-data/tools/pylib tomli`, once.
JETSON_PYTHONPATH = "~/nanocodec-data/tools/pylib"
JETSON_TIMED = "~/nanocodec-data/jetson-timed.sh"
#: The board's Python for the release tools: its system python3 is 3.10, and
#: preset_identity.py's cache reads TOML (tomllib, 3.11+); 0.13.0's check failed on it.
JETSON_PYTHON = "~/.local/bin/python3.12"
#: The sources an aarch64 build and its checks need (the presets live in crates/).
JETSON_SOURCES = ("crates", "Cargo.toml", "Cargo.lock", "rust-toolchain.toml", ".cargo",
                  "docs/benchmark-fairness.toml", "eval/nceval",
                  str(TRAINING_SET.relative_to(REPO)),
                  # the whole tools/dev: preset_identity.py imports its neighbours (land_scope,
                  # preset_identity_cache, build_cache), and 0.13.0's board check failed on
                  # each in turn when they were listed one by one
                  "tools/anchors/pgo_train.py", "tools/dev")
#: JETSON_SOURCES taken from this checkout, not the release commit: the release tools and
#: the evaluation library they import (both tooling; no binary is built from them).
LAUNCH_TREE_SOURCES = ("tools/", "eval/")
#: The Jetson's PGO-over-plain cycle check: one preset, one clip, min of the rounds.
CYCLES_ROUNDS = 3
CYCLES_CLIP = "crowd_mot17_09"
CYCLES_ARGS = ("encode --codec av1 --preset fast --input {} --width 1280 --height 720 "
               "--fps 30 --frames 60 --intra-period 300 --output /dev/null")
CYCLES_KBPS = 600
#: The aarch64 build on a rented Graviton box (--aarch64-on aws, when the Jetson is busy:
#: on 2026-11-27 it was timing BP-4): tools/dev/aws_choose.py build-arm's pick (cold
#: release build 243 s, docs/aws-cost-guide.md section 5), spot; the budget covers the
#: lifetime at the session's bid. The same build and identity check as on the board, with
#: the PC's toolchain (aws_reference_builds.RUST_TOOLCHAIN) and the board's identity clip.
AWS_ARM_TYPE, AWS_ARM_REGION = "c8g.8xlarge", "eu-north-1"
AWS_ARM_BUDGET_USD, AWS_ARM_LIFETIME_MINUTES, AWS_ARM_ROOT_GB = 2.0, 90, 40
AWS_ARM_JOBS = 32
AWS_RUST_TOOLCHAIN = "1.99.1"
AWS_PACKAGES = "build-essential zstd python3"
AWS_BUILD_MINUTES, AWS_IDENTITY_MINUTES, AWS_STALL_MINUTES = 60, 30, 15
AWS_IDENTITY_CLIP = DATA / "clips/quick" / f"{CYCLES_CLIP}.yuv"
#: The box's working directory, under its home.
AWS_REMOTE = "release-aarch64"
ARCHES = ("x86_64", "aarch64")
ARTIFACTS = ("nanocodec", "libnanocodec.a", "libnanocodec.so")
CAPI_HEADER = "crates/nc-capi/include/nanocodec.h"

# --- GitHub -------------------------------------------------------------------------------

GH_REPO = "cribbinsb/nanocodec"
#: Notes added after the tag (in RELEASE_ROOT/vX.Y.Z), appended to the CHANGELOG section.
NOTES_EXTRA = "notes-extra.md"


def say(line: str) -> None:
    print(f"[release {datetime.datetime.now():%H:%M:%S}] {line}", flush=True)


def alarm(line: str) -> None:
    """`say`, and on stderr too unless it is the same file as stdout (the run log)."""
    say(line)
    try:
        same = os.path.samestat(os.fstat(sys.stdout.fileno()), os.fstat(sys.stderr.fileno()))
    except (OSError, ValueError, AttributeError):  # a captured stream has no descriptor
        same = False
    if not same:
        print(f"[release {datetime.datetime.now():%H:%M:%S}] {line}", file=sys.stderr,
              flush=True)


def run(cmd: list[str], cwd: Path = REPO, log: Path | None = None, check: bool = True,
        capture: bool = False, env: dict[str, str] | None = None) -> str:
    """Run `cmd`; its output to `log` (appended) or captured and returned."""
    say(f"$ {shlex.join(cmd)}" + (f"  [{log}]" if log else ""))
    full_env = {**os.environ, **env} if env else None
    if log:
        log.parent.mkdir(parents=True, exist_ok=True)
        with log.open("a") as out:
            status = subprocess.run(cmd, cwd=cwd, stdout=out, stderr=subprocess.STDOUT,
                                    stdin=subprocess.DEVNULL, env=full_env).returncode
        if check and status:
            raise SystemExit(f"failed ({status}): see {log}")
        return ""
    result = subprocess.run(cmd, cwd=cwd, capture_output=capture, text=True,
                            stdin=subprocess.DEVNULL, env=full_env)
    if check and result.returncode:
        raise SystemExit(f"failed ({result.returncode}): {shlex.join(cmd)}\n"
                         f"{(result.stderr or '')[-2000:]}")
    return (result.stdout or "").strip() if capture else ""


def git(*args: str, cwd: Path = REPO) -> str:
    return subprocess.run(["git", "-C", str(cwd), *args], check=True, capture_output=True,
                          text=True).stdout.strip()


def jetson_host() -> str:
    sys.path.insert(0, str(REPO / "eval"))
    from nceval.localenv import require
    return require("NC_JETSON")


def cycles_rate() -> str:
    """The cycle check's rate under the benchmark's conditions (nceval.fairness.own_mode):
    PGO is judged on the code paths the benchmark runs (strict re-codes, held frames)."""
    sys.path.insert(0, str(REPO / "eval"))
    from nceval import fairness
    return " ".join(fairness.own_mode(CYCLES_KBPS, None, fairness.conditions()))


def jetson(command: str, log: Path | None = None) -> str:
    return run(["ssh", "-o", "BatchMode=yes", jetson_host(), command], log=log,
               capture=log is None)


def load_module(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def version_tuple(version: str) -> tuple[int, ...]:
    return tuple(int(part) for part in version.split("."))


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as source:
        for block in iter(lambda: source.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


# --- verified commits -----------------------------------------------------------------------

def verified_commits() -> dict[str, set[str]]:
    """Every commit each part of `land.sh --verify` passed (full hashes): the durable
    history, the current head files and the verify logs still kept (LOG_DAYS). A streams
    pass counts only while it is the commit's latest streams verdict
    (verify_state.stream_verified): a later mismatch on the same commit takes it back."""
    found: dict[str, set[str]] = {"streams": set(), "tests": set()}
    if VERIFY_HISTORY.is_file():
        for line in VERIFY_HISTORY.read_text().splitlines():
            part, commit, *_ = line.split()
            if part in found:  # not `streams-failed`: verify_state reads the verdicts
                found[part].add(commit)
    for part, path in VERIFY_HEADS.items():
        if path.is_file():
            found[part].add(path.read_text().strip())
    for log in sorted(VERIFY_LOGS.glob("*.console")):
        for line in log.read_text(errors="replace").splitlines():
            match = VERIFIED_LINE.match(line.strip())
            if match:
                found[match[1]].add(match[2])
    full = {part: {full_commit(c) for c in commits if full_commit(c)}
            for part, commits in found.items()}
    verify_state = load_module("verify_state", REPO / "tools" / "dev" / "verify_state.py")
    full["streams"] = {c for c in full["streams"]
                       if verify_state.stream_verified(c, RUN, full["streams"])}
    return full


def full_commit(commit: str) -> str | None:
    result = subprocess.run(["git", "-C", str(REPO), "rev-parse", "-q", "--verify",
                             f"{commit}^{{commit}}"], capture_output=True, text=True)
    return result.stdout.strip() if result.returncode == 0 else None


def pick_commit(requested: str | None) -> str:
    """The release's base: `requested`, or the newest integration commit that passed
    both verify parts; refused unless both passed it."""
    # Only stream conformance gates a release (owner, 2026-12-01): a failing page or tooling
    # test must never hold back shipping the codec; the tests part is reported, not required.
    verified = verified_commits()
    if requested:
        commit = full_commit(requested) or sys.exit(f"no commit {requested}")
        if commit not in verified["streams"]:
            sys.exit(f"{commit[:9]} has not passed `land.sh --verify streams`: run it while "
                     f"it is the head, or pick a verified one")
        if commit not in verified["tests"]:
            say(f"note: {commit[:9]} has not passed the tests part of land.sh --verify")
        return commit
    for commit in git("rev-list", "--first-parent", "-2000", INTEGRATION).split():
        if commit in verified["streams"]:
            return commit
    sys.exit("no integration commit passed stream verification: run "
             "tools/dev/land.sh --verify streams")


def last_release(base: str) -> tuple[str, str]:
    """(commit, version) of the newest release before `base`: a vX.Y.Z tag on its
    history, else the newest `release X.Y.Z` commit subject."""
    tags = [t for t in git("tag", "--merged", base, "--sort=-v:refname", "v*").split()
            if re.fullmatch(r"v\d+\.\d+\.\d+", t)]
    if tags:
        return git("rev-list", "-1", tags[0]), tags[0][1:]
    for line in git("log", "--first-parent", "--format=%H %s", base).splitlines():
        commit, _, subject = line.partition(" ")
        match = RELEASE_SUBJECT.match(subject)
        if match:
            return commit, match[1]
    sys.exit("no earlier release (tag or `release X.Y.Z` commit) to draft the CHANGELOG from")


# --- version bump and CHANGELOG -------------------------------------------------------------

def bump_files(tree: Path, old: str, new: str) -> None:
    """The workspace version, the internal dependency versions, the lockfile's
    entries of our packages and the crate README's dependency line: `old` -> `new`."""
    manifest = tree / "Cargo.toml"
    text = manifest.read_text()
    text, package = re.subn(r'(\[workspace\.package\]\nversion = ")' + re.escape(old) + '"',
                            r"\g<1>" + new + '"', text)
    text, deps = re.subn(r'(package = "nanocodec-[a-z0-9-]+", version = ")' + re.escape(old)
                         + '"', r"\g<1>" + new + '"', text)
    if package != 1 or not deps:
        sys.exit(f"Cargo.toml: workspace version {old} not found as expected")
    manifest.write_text(text)
    lock = tree / "Cargo.lock"
    text, entries = re.subn(r'(name = "nanocodec[a-z0-9-]*"\nversion = ")' + re.escape(old)
                            + '"', r"\g<1>" + new + '"', lock.read_text())
    if not entries:
        sys.exit(f"Cargo.lock: no nanocodec package at {old}")
    lock.write_text(text)
    readme = tree / CRATE_README
    short_old, short_new = old.rsplit(".", 1)[0], new.rsplit(".", 1)[0]
    text = readme.read_text().replace(f'version = "{short_old}"', f'version = "{short_new}"')
    readme.write_text(text)


def check_lockfile(tree: Path) -> None:
    """The lockfile is exactly what cargo would write: a `--locked` build of the tag
    works (no network: the dependencies are unchanged). Without --no-deps, so every
    package's entry is checked, the workspace members' versions too."""
    run([str(CARGO), "metadata", "--locked", "--offline", "--format-version", "1"],
        cwd=tree, capture=True)


def changelog_draft(version: str, since: str, since_version: str, base: str) -> str:
    """A CHANGELOG section for a human to rewrite: the speed note, then the commit
    subjects since the last release grouped by their area prefix (internal areas
    counted only)."""
    subjects = git("log", "--no-merges", "--format=%s", f"{since}..{base}").splitlines()
    groups: dict[str, list[str]] = {}
    for subject in subjects:
        area, sep, rest = subject.partition(":")
        key = area.strip().lower() if sep and len(area) <= 24 and " " not in area.strip() \
            else "other"
        groups.setdefault(key, []).append(rest.strip() if key != "other" else subject)
    today = datetime.date.today().isoformat()
    lines = [f"## {version} ({today})", DRAFT_MARKER, "", SPEED_NOTE, "",
             f"### Changes since {since_version} ({len(subjects)} commits; draft, by area)"]
    internal = []
    for area in sorted(groups, key=lambda a: (-len(groups[a]), a)):
        if area in INTERNAL_AREAS:
            internal.append(f"{area} {len(groups[area])}")
            continue
        lines += ["", f"#### {area} ({len(groups[area])})", *(f"- {s}" for s in groups[area])]
    if internal:
        lines += ["", f"Internal (not listed): {', '.join(internal)}."]
    return "\n".join(lines) + "\n\n"


def insert_changelog(tree: Path, section: str) -> None:
    path = tree / "CHANGELOG.md"
    text = path.read_text()
    head = "# Changelog\n\n"
    if not text.startswith(head):
        sys.exit("CHANGELOG.md does not start with '# Changelog'")
    path.write_text(head + section + text[len(head):])


def changelog_section(text: str, version: str) -> str:
    """One version's CHANGELOG section, without its heading."""
    match = re.search(rf"^## {re.escape(version)} \(.*?\)\n(.*?)(?=^## |\Z)", text, re.M | re.S)
    if not match:
        sys.exit(f"CHANGELOG.md has no section {version}")
    return match[1].strip() + "\n"


# --- the release ----------------------------------------------------------------------------

class Release:
    def __init__(self, args: argparse.Namespace):
        self.args = args
        self.version = args.version
        self.real = args.real
        self.publish = args.yes_publish
        self.pipe_clean = args.pipe_clean
        self.name = f"v{self.version}" + ("" if self.real else "-dry")
        self.root = RELEASE_ROOT / self.name
        self.tree = WORKTREES / f"release-{self.name}"
        self.state_file = self.root / "state.json"
        self.root.mkdir(parents=True, exist_ok=True)
        self.state = (json.loads(self.state_file.read_text()) if self.state_file.is_file()
                      else {"version": self.version, "stages": {}})
        #: Stages run side by side (STAGE_NEEDS): the state and its file are shared.
        self.state_lock = threading.RLock()
        #: This run's stages: each one's event is set when it ends, done or failed.
        self.running: dict[str, threading.Event] = {}
        self.failed: set[str] = set()

    def save(self) -> None:
        with self.state_lock:
            self.state_file.write_text(json.dumps(self.state, indent=1) + "\n")

    def log(self, name: str) -> Path:
        return self.root / "logs" / f"{name}.log"

    @property
    def commit(self) -> str:
        return self.state["release_commit"]

    @property
    def short(self) -> str:
        return self.commit[:SHORT]

    @property
    def binary_commit(self) -> str:
        """The commit the shipped binaries are built from: the release
        commit, or an earlier one whose builds exist and from which it differs only in
        files no binary is built from (BINARY_NEUTRAL; reuse_binaries)."""
        return self.state.get("binary_commit") or self.commit

    @property
    def binary_short(self) -> str:
        return self.binary_commit[:SHORT]

    @property
    def build_key(self) -> str:
        """A build's cache key: the binaries' commit, and whether it is a pipe-clean's."""
        return self.binary_short + ("-pipeclean" if self.pipe_clean else "")

    def builds(self, arch: str) -> Path:
        return BUILDS / self.build_key / arch

    def version_line(self) -> str:
        return f"nanocodec {self.version} {self.binary_commit}"

    def reuse_binaries(self) -> None:
        """Never rebuild for a change no binary is built from: an earlier release commit
        of this version with complete builds of both architectures, differing from the
        release commit only in BINARY_NEUTRAL files, provides the binaries (0.3.0: the
        lockfile fixed after its builds were made)."""
        if self.state.get("binary_commit") or not BUILDS.is_dir():
            return
        for build in sorted(BUILDS.iterdir()):
            commit = full_commit(build.name)
            if (not commit or commit == self.commit or build.name.endswith("-pipeclean")
                    or not all((build / arch / a).is_file() for arch in ARCHES
                               for a in ARTIFACTS)):
                continue
            changed = git("diff", "--name-only", commit, self.commit).split()
            if (git("rev-parse", f"{commit}~1") == git("rev-parse", f"{self.commit}~1")
                    and all(binary_neutral(path) for path in changed)):
                say(f"binaries of {commit[:9]} reused: it differs from {self.short} only in "
                    f"{', '.join(changed)}")
                self.state["binary_commit"] = commit
                self.save()
                return

    # --- stage 1: commit ----------------------------------------------------------------

    def stage_commit(self) -> dict:
        base = pick_commit(self.args.commit)
        current = re.search(r'\[workspace\.package\]\nversion = "([^"]+)"',
                            git("show", f"{base}:Cargo.toml"))[1]
        if version_tuple(self.version) <= version_tuple(current):
            sys.exit(f"{self.version} is not after the workspace's {current}")
        check_launch_tree(base)
        since, since_version = last_release(base)
        say(f"release {self.version}: base {base[:9]} (streams verified), "
            f"last release {since_version} at {since[:9]}")
        if self.real and git("tag", "-l", f"v{self.version}"):
            sys.exit(f"tag v{self.version} exists")
        if not (self.tree / ".git").exists():
            run(["git", "worktree", "add", "--detach", str(self.tree), base])
        head = git("rev-parse", "HEAD", cwd=self.tree)
        if head != base and git("rev-parse", "HEAD~1", cwd=self.tree) == base:
            say(f"release commit {head[:9]} exists on {base[:9]}: kept")
            release = head
        else:
            if head != base:
                run(["git", "checkout", "-q", "--detach", base], cwd=self.tree)
            release = self.make_release_commit(base, current, since, since_version)
        self.check_release_diff(base, release)
        check_lockfile(self.tree)
        if self.real:
            self.tag_and_land(release)
        return {"base_commit": base, "release_commit": release, "previous": since_version}

    def make_release_commit(self, base: str, current: str, since: str,
                            since_version: str) -> str:
        changelog = self.tree / "CHANGELOG.md"
        if f"## {self.version} (" not in changelog.read_text():
            bump_files(self.tree, current, self.version)
            insert_changelog(self.tree, changelog_draft(self.version, since, since_version, base))
            say(f"drafted CHANGELOG {self.version} in {changelog}")
        if self.real and DRAFT_MARKER in changelog.read_text():
            sys.exit(f"edit the drafted section of {changelog} (and delete its marker line), "
                     f"then run this again")
        # every workspace member's lockfile entry at the new version (bump_files moves only
        # the nanocodec-* packages; 0.3.0 shipped nc-checkasm at 0.2.0 in its first cut)
        run([str(CARGO), "update", "--workspace", "--offline"], cwd=self.tree, capture=True)
        check_lockfile(self.tree)
        run(["git", "add", "--", *RELEASE_FILES], cwd=self.tree)
        run(["git", "commit", "-q", "-m",
             f"release {self.version}: workspace version, lockfile, crate README, CHANGELOG"],
            cwd=self.tree)
        return git("rev-parse", "HEAD", cwd=self.tree)

    def check_release_diff(self, base: str, release: str) -> None:
        changed = set(git("diff", "--name-only", base, release).split())
        extra = changed - set(RELEASE_FILES)
        if extra or git("rev-parse", f"{release}~1") != base:
            sys.exit(f"the release commit must be one commit on {base[:9]} touching only "
                     f"{', '.join(RELEASE_FILES)}; it touches {sorted(extra)}")

    def tag_and_land(self, release: str) -> None:
        """--real: branch and tag the release commit; land the same change on the
        integration branch."""
        branch, tag = f"release/v{self.version}", f"v{self.version}"
        if not git("branch", "--list", branch):
            run(["git", "branch", branch, release])
        if not git("tag", "-l", tag):
            run(["git", "tag", "-a", tag, "-m", f"nanocodec {self.version}", release])
        if self.state.get("landed"):
            return
        lander = WORKTREES / f"release-land-v{self.version}"
        land_branch = f"release-land/v{self.version}"
        if not (lander / ".git").exists():
            run(["git", "worktree", "add", "-b", land_branch, str(lander), INTEGRATION])
        if git("log", "-1", "--format=%s", cwd=lander).startswith(f"release {self.version}:"):
            say("the release change is already on the landing branch")
        else:
            run(["git", "cherry-pick", release], cwd=lander)
        run(["tools/dev/land.sh"], cwd=lander, log=self.log("land-release"))
        self.state["landed"] = git("rev-parse", "HEAD", cwd=lander)
        self.save()

    # --- stage 2: PGO builds and their checks --------------------------------------------

    def stage_pgo(self) -> dict:
        prepare_training_clips()
        with ThreadPoolExecutor(2) as pool:
            jobs = {"x86_64": pool.submit(self.build_x86), "aarch64": pool.submit(self.build_aarch64)}
            return {arch: job.result() for arch, job in jobs.items()}

    def training_env(self) -> str:
        """pgo_build.sh's training variables, run from the source tree (which holds the set)."""
        codecs = f" PGO_CODECS={PIPE_CLEAN_CODECS}" if self.pipe_clean else ""
        return (f"PGO_CAPI=1 PGO_TRAINING_SET={TRAINING_SET.relative_to(REPO)} "
                f"PGO_CLIP_DIR=$HOME/{TRAIN_DIR.relative_to(Path.home())}{codecs}")

    def build_x86(self) -> dict:
        """The x86_64 PGO and plain builds on the remote box (cached), then the
        identity check here."""
        out = self.builds("x86_64")
        began = time.monotonic()
        if not self.cached(out):
            # this checkout's pgo_build.sh (the release commit's may predate PGO_CAPI)
            tool = self.root / "pgo_build.sh"
            shutil.copy2(REPO / "tools/dev/pgo_build.sh", tool)
            unpack = " && ".join(
                f"zstd -d -q -f ~/{(TRAIN_ZST_DIR / c).relative_to(Path.home())}.yuv.zst "
                f"-o ~/{(TRAIN_DIR / c).relative_to(Path.home())}.yuv" for c in TRAINING_CLIPS)
            command = (
                f"mkdir -p ~/{TRAIN_DIR.relative_to(Path.home())} && {unpack} && "
                f"~/.cargo/bin/rustup component add llvm-tools >/dev/null && "
                f"cp ~/{tool.relative_to(Path.home())} tools/dev/pgo_build.sh && "
                f"mkdir -p {REMOTE_OUT}/pgo {REMOTE_OUT}/plain && "
                f"{self.training_env()} tools/dev/pgo_build.sh . target/release-pgo "
                f"{REMOTE_OUT}/pgo/nanocodec && "
                f"CARGO_TARGET_DIR=target/release-plain cargo build -q --release --bin nanocodec && "
                f"cp target/release-plain/release/nanocodec {REMOTE_OUT}/plain/nanocodec")
            run([str(NC_REMOTE), "run", *RELEASE_REMOTE_PLAN, "--worktree", str(self.tree),
                 "--name", REMOTE_JOB,
                 "--sync", str(TRAIN_ZST_DIR), "--sync", str(tool), "--fetch", REMOTE_OUT,
                 "--", command],
                log=self.log("pgo-x86_64"))
            self.collect(self.tree / REMOTE_OUT / "pgo", self.tree / REMOTE_OUT / "plain", out)
        build_minutes = (time.monotonic() - began) / 60
        self.check_version(run([str(out / "nanocodec"), "--version"], capture=True))
        began = time.monotonic()
        identity = self.identity_x86(out)
        return {"build_minutes": round(build_minutes, 1), "identity": identity,
                "identity_minutes": round((time.monotonic() - began) / 60, 1),
                "sha256": {a: sha256(out / a) for a in ARTIFACTS}}

    def cached(self, out: Path) -> bool:
        """A complete build directory of this commit (its CLI names the commit)."""
        binary = out / "nanocodec"
        if not (binary.is_file() and (out / "plain" / "nanocodec").is_file()
                and all((out / a).is_file() for a in ARTIFACTS)):
            return False
        if out.parent.name.endswith("-pipeclean") != self.pipe_clean:
            return False
        try:
            self.check_version(run([str(binary), "--version"], capture=True))
        except SystemExit:
            return False
        say(f"{out}: cached")
        return True

    def collect(self, pgo: Path, plain: Path, out: Path) -> None:
        (out / "plain").mkdir(parents=True, exist_ok=True)
        for artifact in ARTIFACTS:
            shutil.copy2(pgo / artifact, out / artifact)
        shutil.copy2(plain / "nanocodec", out / "plain" / "nanocodec")

    def check_version(self, line: str) -> None:
        if line.strip() != self.version_line():
            raise SystemExit(f"build says {line.strip()!r}, not {self.version_line()!r}")

    def identity_x86(self, out: Path) -> str:
        """Every shipped preset: PGO and plain builds code identical streams (PC clips).
        The release tree's tool: it lists the presets of its own tree (a launch tree's
        would check that tree's presets, not the release's)."""
        log = self.log("identity-x86_64")
        run([*MEMORY_SCOPE, "python3", str(self.tree / "tools/dev/preset_identity.py"),
             str(out / "plain" / "nanocodec"), str(out / "nanocodec"), "--jobs", "8"], log=log)
        return log.read_text().strip().splitlines()[-1]

    def build_aarch64(self) -> dict:
        """The aarch64 PGO and plain builds on the Jetson (cached), the identity check
        and the PGO-over-plain cycle count there; or on a rented box (--aarch64-on aws)."""
        if self.args.aarch64_on == "aws":
            return self.build_aarch64_aws()
        out = self.builds("aarch64")
        remote = f"{JETSON_ROOT}/{self.build_key}"
        host = jetson_host()
        began = time.monotonic()
        if not self.cached_aarch64(out):
            if not self.built_on_jetson(remote):
                self.build_on_jetson(remote, host)
            fetched = self.root / "fetch-aarch64"
            fetched.mkdir(exist_ok=True)
            run(["rsync", "-a", f"{host}:{remote}/pgo/", f"{fetched}/pgo/"])
            run(["rsync", "-a", f"{host}:{remote}/plain/", f"{fetched}/plain/"])
            self.collect(fetched / "pgo", fetched / "plain", out)
            shutil.rmtree(fetched)
        build_minutes = (time.monotonic() - began) / 60
        self.check_version(jetson(f"~/{remote}/pgo/nanocodec --version"))
        began = time.monotonic()
        log = self.log("identity-aarch64")
        # --local: the board runs its own identity (preset_identity goes to the build box by
        # default since 2026-11-21, which the board has no client for)
        jetson(f"cd ~/{remote}/src && {JETSON_BUILD} nice -n 19 {JETSON_PYTHON} tools/dev/preset_identity.py "
               f"~/{remote}/plain/nanocodec ~/{remote}/pgo/nanocodec "
               f"--clip-dir {JETSON_IDENTITY_CLIPS} --jobs {JETSON_JOBS} --local", log=log)
        identity = log.read_text().strip().splitlines()[-1]
        identity_minutes = (time.monotonic() - began) / 60
        return {"build_minutes": round(build_minutes, 1), "identity": identity,
                "identity_minutes": round(identity_minutes, 1),
                "cycles": self.jetson_cycles(remote),
                "sha256": {a: sha256(out / a) for a in ARTIFACTS}}

    def built_on_jetson(self, remote: str) -> bool:
        """Both builds of this commit already on the board (a resumed stage)."""
        names = " ".join(f"~/{remote}/pgo/{a}" for a in ARTIFACTS)
        lines = jetson(f"ls {names} >/dev/null 2>&1 && ~/{remote}/pgo/nanocodec --version && "
                       f"~/{remote}/plain/nanocodec --version || true").splitlines()
        done = lines == [self.version_line()] * 2
        if done:
            say(f"Jetson builds of {self.short} exist: kept")
        return done

    def build_on_jetson(self, remote: str, host: str) -> None:
        self.jetson_sources(remote)
        clips = TRAIN_DIR.relative_to(Path.home())
        jetson(f"mkdir -p ~/{clips}")
        run(["rsync", "-a", f"{TRAIN_DIR}/", f"{host}:{clips}/"])
        build = (
            f"cd ~/{remote}/src && ~/.cargo/bin/rustup component add llvm-tools >/dev/null && "
            f"mkdir -p ~/{remote}/pgo ~/{remote}/plain && "
            f"{JETSON_BUILD} nice -n 19 env JOBS={JETSON_JOBS} NC_BUILD_COMMIT={self.commit} "
            f"PYTHONPATH={JETSON_PYTHONPATH} {self.training_env()} "
            f"bash tools/dev/pgo_build.sh . ~/{JETSON_TARGETS}/pgo "
            f"~/{remote}/pgo/nanocodec && "
            f"{JETSON_BUILD} nice -n 19 env NC_BUILD_COMMIT={self.commit} "
            f"~/.cargo/bin/cargo build -q --release -j{JETSON_JOBS} --bin nanocodec "
            f"--target-dir ~/{JETSON_TARGETS}/plain && "
            f"cp ~/{JETSON_TARGETS}/plain/release/nanocodec ~/{remote}/plain/nanocodec")
        jetson(build, log=self.log("pgo-aarch64"))

    def cached_aarch64(self, out: Path) -> bool:
        return (all((out / a).is_file() for a in ARTIFACTS)
                and (out / "plain" / "nanocodec").is_file()
                and out.parent.name.endswith("-pipeclean") == self.pipe_clean)

    def jetson_sources(self, remote: str) -> None:
        """The release commit's build inputs unpacked on the board (sources_archive)."""
        archive = self.sources_archive(self.root / "aarch64-sources.tar")
        with archive.open("rb") as stream:
            subprocess.run(["ssh", "-o", "BatchMode=yes", jetson_host(),
                            f"mkdir -p ~/{remote}/src && tar -x -C ~/{remote}/src"],
                           stdin=stream, check=True)
        archive.unlink()

    def sources_archive(self, archive: Path) -> Path:
        """The release commit's aarch64 build inputs as a tar (git archive), with the
        release tools of this checkout and the evaluation library they import (the
        release commit may predate them: 2026-11-21's dry run on an older base shipped
        today's preset_identity.py beside the base's nceval, without nceval.tempdirs)."""
        sources = [p for p in JETSON_SOURCES if not p.startswith(LAUNCH_TREE_SOURCES)
                   and subprocess.run(["git", "-C", str(REPO), "cat-file", "-e",
                                       f"{self.commit}:{p}"], capture_output=True).returncode == 0]
        run(["git", "archive", "--format=tar", "-o", str(archive), self.commit, *sources])
        with tarfile.open(archive, mode="a") as tar:
            for tool in (p for p in JETSON_SOURCES if p.startswith(LAUNCH_TREE_SOURCES)):
                tar.add(REPO / tool, arcname=tool,
                        filter=lambda info: None if "__pycache__" in info.name else info)
        return archive

    def build_aarch64_aws(self) -> dict:
        """--aarch64-on aws: the aarch64 PGO and plain builds and their identity check on
        one rented Graviton spot box (aws_session: terminated on every exit), the board's
        commands with its clip; cached like the board's builds, with the identity log
        beside them. A reclaim fails the stage; the resume redoes the box's work."""
        out = self.builds("aarch64")
        identity_log = out / "identity-aws.log"
        began = time.monotonic()
        if not (self.cached_aarch64(out) and identity_log.is_file()):
            self.run_on_graviton(out, identity_log)
        build_minutes = (time.monotonic() - began) / 60
        shutil.copy2(identity_log, self.log("identity-aarch64"))
        identity = identity_log.read_text().strip().splitlines()[-1]
        if not re.fullmatch(r"\d+/\d+ streams identical", identity):
            sys.exit(f"aarch64 identity: {identity}")
        return {"build_minutes": round(build_minutes, 1), "identity": identity,
                "built_on": f"{AWS_ARM_TYPE} spot ({AWS_ARM_REGION})",
                "cycles": "not measured (rented box, not the Jetson)",
                "sha256": {a: sha256(out / a) for a in ARTIFACTS}}

    def run_on_graviton(self, out: Path, identity_log: Path) -> None:
        sys.path.insert(0, str(REPO / "tools/dev"))
        from aws_session import Session, SessionSpec
        stage = self.root / "aws-aarch64-stage"
        if stage.exists():
            shutil.rmtree(stage)
        (stage / "clips").mkdir(parents=True)
        self.sources_archive(stage / "src.tar")
        for clip in TRAINING_CLIPS:
            (stage / "clips" / f"{clip}.yuv.zst").symlink_to(TRAIN_ZST_DIR / f"{clip}.yuv.zst")
        run(["zstd", "-q", "-T0", "-f", str(AWS_IDENTITY_CLIP), "-o",
             str(stage / f"{AWS_IDENTITY_CLIP.name}.zst")])
        home = f"/home/ubuntu/{AWS_REMOTE}"
        train = TRAIN_DIR.relative_to(Path.home())
        unpack = " && ".join(f"zstd -d -q -f clips/{c}.yuv.zst -o ~/{train}/{c}.yuv"
                             for c in TRAINING_CLIPS)
        cargo = "~/.cargo/bin/cargo"
        build = (
            f"cd {home} && sudo DEBIAN_FRONTEND=noninteractive apt-get -qq update && "
            f"sudo DEBIAN_FRONTEND=noninteractive apt-get -qq install -y {AWS_PACKAGES} "
            f">/dev/null && curl --proto '=https' -sSf https://sh.rustup.rs | sh -s -- -y -q "
            f"--profile minimal --default-toolchain {AWS_RUST_TOOLCHAIN} -c llvm-tools && "
            f"mkdir -p src out/pgo out/plain identity-clips ~/{train} && tar -C src -xf src.tar && "
            f"{unpack} && zstd -d -q -f {AWS_IDENTITY_CLIP.name}.zst -o "
            f"identity-clips/{AWS_IDENTITY_CLIP.name} && cd src && "
            f"env JOBS={AWS_ARM_JOBS} NC_BUILD_COMMIT={self.commit} {self.training_env()} "
            f"bash tools/dev/pgo_build.sh . {home}/target/pgo {home}/out/pgo/nanocodec && "
            f"env NC_BUILD_COMMIT={self.commit} {cargo} build -q --release -j{AWS_ARM_JOBS} "
            f"--bin nanocodec --target-dir {home}/target/plain && "
            f"cp {home}/target/plain/release/nanocodec {home}/out/plain/nanocodec && "
            f"{home}/out/pgo/nanocodec --version")
        identity = (f"cd {home}/src && python3 tools/dev/preset_identity.py "
                    f"{home}/out/plain/nanocodec {home}/out/pgo/nanocodec "
                    f"--clip-dir {home}/identity-clips --jobs {AWS_ARM_JOBS} --local")
        spec = SessionSpec(region=AWS_ARM_REGION, instance_type=AWS_ARM_TYPE, arch="arm64",
                           purpose=f"release {self.version} aarch64 PGO",
                           lifetime_minutes=AWS_ARM_LIFETIME_MINUTES,
                           budget_usd=AWS_ARM_BUDGET_USD, root_gb=AWS_ARM_ROOT_GB)
        fetched = self.root / "fetch-aarch64"
        try:
            with Session(spec) as session:
                session.upload(stage, home)
                session.run_detached(build, f"{home}/build.log", AWS_BUILD_MINUTES,
                                     stall_minutes=AWS_STALL_MINUTES)
                session.run_detached(identity, f"{home}/identity.log", AWS_IDENTITY_MINUTES,
                                     stall_minutes=AWS_STALL_MINUTES)
                session.ssh(f"cp {home}/build.log {home}/identity.log {home}/out/")
                session.download(f"{home}/out", fetched)
        finally:
            shutil.rmtree(stage)
        self.collect(fetched / "pgo", fetched / "plain", out)
        shutil.copy2(fetched / "build.log", self.log("pgo-aarch64"))
        shutil.copy2(fetched / "identity.log", identity_log)
        shutil.rmtree(fetched)
        # the box's last line: the PGO CLI's --version (it cannot run here)
        self.check_version(self.log("pgo-aarch64").read_text().strip().splitlines()[-1])

    def jetson_cycles(self, remote: str) -> str:
        """PGO over plain on the Jetson's timing core (jperf: min of rounds, one preset)."""
        jetson(f"cd ~/{remote} && ln -sf plain/nanocodec nanocodec-plain && "
               f"ln -sf pgo/nanocodec nanocodec-pgo")
        log = self.log("cycles-aarch64")
        jetson(f"cd ~/{remote} && {JETSON_TIMED} python3 src/tools/dev/jperf.py "
               f"--rounds {CYCLES_ROUNDS} --input {JETSON_IDENTITY_CLIPS}/{CYCLES_CLIP}.yuv "
               f"nanocodec-plain nanocodec-pgo -- {CYCLES_ARGS} {cycles_rate()}", log=log)
        return " | ".join(line.strip() for line in log.read_text().splitlines()
                          if "nanocodec-" in line and "instr" in line)

    # --- stage 3: crates ------------------------------------------------------------------

    def stage_crates(self) -> dict:
        """The release tree's own script: it publishes the workspace it sits in (2026-11-20:
        the launch tree's script published the launch tree, at 0.4.0)."""
        script = "tools/release/publish_crates.sh"
        check_tree_version(self.tree, self.version)
        if self.publish:
            # the real upload runs here, with this PC's `cargo login`, from the clean tag
            run(["bash", str(self.tree / script), "--yes-publish"], cwd=self.tree,
                log=self.log("crates-publish"))
            return {"published": True}
        # the dry run packages and builds every crate: on the build box (no .git there,
        # so cargo sees no dirty files)
        run([str(NC_REMOTE), "run", *RELEASE_REMOTE_PLAN, "--worktree", str(self.tree),
             "--name", REMOTE_JOB,
             "--", f"bash {script}"], log=self.log("crates-dry-run"))
        return {"published": False, "dry_run": "passed"}

    # --- stage 4: GitHub release ----------------------------------------------------------

    def stage_github(self) -> dict:
        out = self.root / "github"
        out.mkdir(exist_ok=True)
        files = []
        header = self.tree / CAPI_HEADER
        for arch in ARCHES:
            name = f"nanocodec-{self.version}-{arch}-linux"
            tarball = out / f"{name}.tar.gz"
            with tarfile.open(tarball, "w:gz") as tar:
                for artifact in ARTIFACTS:
                    tar.add(self.builds(arch) / artifact, arcname=f"{name}/{artifact}")
                tar.add(header, arcname=f"{name}/include/nanocodec.h")
            files.append(tarball)
        sums = out / "SHA256SUMS"
        sums.write_text("".join(f"{sha256(f)}  {f.name}\n" for f in files))
        notes = out / "notes.md"
        section = changelog_section((self.tree / "CHANGELOG.md").read_text(), self.version)
        # a note decided after the tag (0.6.0: the CBR buffer statement) goes into the release's
        # notes from this release's directory, never into the tagged tree
        extra = self.root / NOTES_EXTRA
        notes.write_text(section + "\n" + (extra.read_text() + "\n" if extra.is_file() else "")
                         + build_notes(self.version) + self.binary_note() + "\n")
        check_tree_version(self.tree, self.version)
        public = self.public_tag_commit()
        tag = f"v{self.version}"
        commands = {"push": ["git", "push", "origin", f"{public}:refs/tags/{tag}"],
                    "release": ["gh", "release", "create", tag, "--repo", GH_REPO,
                                "--verify-tag", "--title", f"nanocodec {self.version}",
                                "--notes-file", str(notes), *map(str, files), str(sums)]}
        script = out / "upload.sh"
        script.write_text("#!/usr/bin/env bash\nset -euo pipefail\n"
                          + "".join(shlex.join(c) + "\n" for c in commands.values()))
        if self.publish:
            # idempotent (2026-11-20: a resume pushed a second v0.5.0 tag object, refused):
            # a tag already there on the same public tree, and its release, are kept
            remote = remote_tag_commit(tag)
            todo = github_actions(remote and git("rev-parse", f"{remote}^{{tree}}"),
                                  git("rev-parse", f"{public}^{{tree}}"),
                                  remote is not None and github_release_exists(tag))
            if not todo:
                say(f"github: {tag} and its release exist at {remote[:9]} (the same tree): "
                    f"kept")
            for action in todo:
                run(commands[action], log=self.log("github"))
            public = remote or public
        return {"files": [f.name for f in files], "public_commit": public,
                "uploaded": self.publish, "script": str(script)}

    def binary_note(self) -> str:
        """Where the binaries come from when not built from the tagged commit."""
        if self.binary_commit == self.commit:
            return ""
        changed = ", ".join(git("diff", "--name-only", self.binary_commit, self.commit).split())
        return (f" The binaries were built from {self.binary_short} (`nanocodec --version` "
                f"names it), which differs from the tagged commit {self.short} only in "
                f"{changed}: no source change, and every shipped preset codes identical "
                f"streams.")

    def public_tag_commit(self) -> str:
        """The public commit the tag names: the release tree minus the internal docs and
        held-back results, parented on the public head (reachable from the tag only)."""
        publish = load_module("publish_public", PUBLISH_PUBLIC)  # its git runs in REPO (main)
        tree = publish.public_tree(self.commit)
        publish.assert_clean(tree, publish.excluded_paths(self.commit))
        parent = git("rev-parse", PUBLIC_REF)
        # no raw video, no large new blob outside the published media (2026-11-21: rec.yuv)
        publish.assert_no_raw_or_large(tree, f"{parent}^{{tree}}")
        message = (f"nanocodec {self.version}\n\nRelease commit {self.commit[:9]}, "
                   f"published tree.\n\n{publish.TRAILER}\n")
        # dated as the release commit, so a rerun makes the same commit object
        date = git("log", "-1", "--format=%cI", self.commit)
        result = subprocess.run(["git", "-C", str(REPO), "commit-tree", tree, "-p", parent,
                                 "-m", message], capture_output=True, text=True, check=True,
                                env={**os.environ, "GIT_AUTHOR_DATE": date,
                                     "GIT_COMMITTER_DATE": date})
        return result.stdout.strip()

    # --- stage 5: mirror and site -----------------------------------------------------------

    def stage_publish(self) -> dict:
        if not self.real:
            run(["python3", str(PUBLISH_PUBLIC), "--dry-run"], cwd=REPO,
                log=self.log("publish-dry-run"))
            return {"mirrored": False}
        run(["git", "update-ref", "refs/heads/overnight", f"refs/heads/{INTEGRATION}"])
        run(["python3", str(OVERNIGHT / "mirror.py")], log=self.log("publish"))
        run(["python3", str(PUBLISH_PUBLIC), "--internal", "refs/heads/overnight"],
            log=self.log("publish"))
        run(["tools/web/publish.sh", f"release {self.version}"], cwd=DEMO_PUBLISH_TREE,
            env={"PUBLISH_BRANCH": INTEGRATION}, log=self.log("publish-site"))
        return {"mirrored": True}

    # --- driver ---------------------------------------------------------------------------

    def stage_estimate(self, stage: str) -> float:
        """Expected wall minutes of `stage` in this mode, once the stages it needs are done."""
        if stage == "crates" and self.publish:
            return CRATES_UPLOAD_MINUTES
        return STAGE_MINUTES[stage]

    def plan(self, stages: list[str]) -> list[str]:
        """The stages to run, printed with when each is expected to end (independent
        stages side by side, STAGE_NEEDS); refused when the whole run passes
        MAX_RELEASE_MINUTES (unless --over-budget)."""
        todo = [s for s in stages if not (self.state["stages"].get(s) and not self.args.start
                                          and not self.args.only)]
        ends: dict[str, float] = {}
        for stage in STAGES:  # in order: every stage's needs come before it
            if stage not in todo:
                ends[stage] = 0.0
            else:
                ends[stage] = (max((ends[need] for need in STAGE_NEEDS[stage]), default=0.0)
                               + self.stage_estimate(stage))
        for stage in stages:
            say(f"plan: {stage:8s} " + (f"ends at ~{ends[stage]:g} min" if stage in todo
                                         else "done earlier"))
        total = max(ends.values())
        say(f"plan: ~{total:g} min in all (limit {MAX_RELEASE_MINUTES})")
        if total > MAX_RELEASE_MINUTES and not self.args.over_budget:
            sys.exit(f"expected ~{total:g} min, over the {MAX_RELEASE_MINUTES}-minute limit: "
                     f"cut the work, or pass --over-budget")
        return todo

    def wait_for(self, stage: str) -> None:
        """Block until `stage` is done: in this run, or recorded by an earlier one."""
        if stage in self.running:
            self.running[stage].wait()
            if stage in self.failed:
                sys.exit(f"{stage} failed")
        elif stage not in self.state["stages"]:
            sys.exit(f"{stage} has not run: run it first")

    def run_stage(self, stage: str) -> None:
        """One stage, once the stages it needs are done; its event set however it ends."""
        try:
            for need in STAGE_NEEDS[stage]:
                self.wait_for(need)
            if stage != "commit" and "release_commit" not in self.state:
                sys.exit("no release commit yet: run the commit stage first")
            if stage != "commit":
                with self.state_lock:
                    self.reuse_binaries()
            say(f"== {stage}")
            began = time.monotonic()
            result = getattr(self, f"stage_{stage}")()
            minutes = round((time.monotonic() - began) / 60, 1)
            with self.state_lock:
                if stage == "commit":
                    self.state.update(base_commit=result["base_commit"],
                                      release_commit=result["release_commit"])
                self.state["stages"][stage] = {"minutes": minutes, **result}
                self.save()
            say(f"== {stage} done in {minutes} min")
        except BaseException:
            self.failed.add(stage)
            raise
        finally:
            self.running[stage].set()

    def execute(self) -> None:
        if "base_commit" in self.state:
            check_launch_tree(self.state["base_commit"])
        start = STAGES.index(self.args.start) if self.args.start else 0
        stages = [self.args.only] if self.args.only else list(STAGES[start:])
        todo = self.plan(stages)
        for stage in stages:
            if stage not in todo:
                say(f"== {stage}: done earlier ({self.state['stages'][stage]['minutes']} min): "
                    f"skipped")
        self.running = {stage: threading.Event() for stage in todo}
        with ThreadPoolExecutor(max(len(todo), 1)) as pool:
            jobs = {stage: pool.submit(self.run_stage, stage) for stage in todo}
        errors = {stage: job.exception() for stage, job in jobs.items() if job.exception()}
        for stage, error in errors.items():
            say(f"== {stage} failed: {error}")
        if errors:
            first = min(errors, key=STAGES.index)
            sys.exit(f"resume with --from {first} (stages done are kept)")
        say(f"state: {self.state_file}")
        print(json.dumps(self.state, indent=1))


#: Files no shipped binary is built from: a release commit differing from built ones only
#: in these reuses their binaries (Release.reuse_binaries).
BINARY_NEUTRAL_FILES = ("Cargo.lock",)


def binary_neutral(path: str) -> bool:
    """Cargo.lock (the binaries were built with the dependencies it pins; a workspace
    member's version line in it is not compiled in) or documentation."""
    return path in BINARY_NEUTRAL_FILES or path.endswith(".md")


def check_launch_tree(base: str, launch: Path = REPO) -> None:
    """The tools of the tree release.py runs from are no older than the code it releases:
    its HEAD contains the release base. (Stages read the release's own files from the
    release tree, never from this one: Release.stage_crates, identity_x86.)"""
    head = git("rev-parse", "HEAD", cwd=launch)
    if subprocess.run(["git", "-C", str(launch), "merge-base", "--is-ancestor", base, head],
                      capture_output=True).returncode:
        sys.exit(f"launch release.py from a tree that contains the release base {base[:9]}: "
                 f"{launch} is at {head[:9]}")


def check_tree_version(tree: Path, version: str) -> None:
    """`tree` is the release's: its workspace version is `version`."""
    found = re.search(r'\[workspace\.package\]\nversion = "([^"]+)"',
                      (tree / "Cargo.toml").read_text())
    if not found or found[1] != version:
        sys.exit(f"{tree} is at version {found[1] if found else '?'}, not {version}: the "
                 f"release's stages run on the release tree")


def remote_tag_commit(tag: str) -> str | None:
    """The commit `tag` names on origin, fetched here (None: no such tag)."""
    listed = git("ls-remote", "origin", f"refs/tags/{tag}")
    if not listed:
        return None
    commit = listed.split()[0]
    if not full_commit(commit):
        run(["git", "fetch", "--no-tags", "origin", f"refs/tags/{tag}"], capture=True)
    return commit


def github_release_exists(tag: str) -> bool:
    return subprocess.run(["gh", "release", "view", tag, "--repo", GH_REPO],
                          capture_output=True).returncode == 0


def github_actions(remote_tree: str | None, public_tree: str, release_exists: bool
                   ) -> list[str]:
    """What the github stage still has to do: push the tag and create the release, or
    the release alone (the tag is there), or nothing; a tag on another tree stops it."""
    if remote_tree is None:
        return ["push", "release"]
    if remote_tree != public_tree:
        sys.exit(f"the remote tag names another tree ({remote_tree[:9]}, the release's is "
                 f"{public_tree[:9]}): a published tag is never moved; check by hand")
    return [] if release_exists else ["release"]


def build_notes(version: str) -> str:
    return (f"Binaries: the `nanocodec` command-line tool and the C API (`libnanocodec.a`, "
            f"`libnanocodec.so`, `include/nanocodec.h`) for x86_64 and aarch64 Linux, "
            f"profile-guided (PGO) release builds of {version}, trained on public clips. "
            f"crates.io carries the same version as source; a "
            f"cargo build of it is a plain release build. SHA256SUMS lists the files' hashes.")


def prepare_training_clips() -> None:
    """The training cuts (TRAINING_SET) as raw I420, cut once from their local sources by
    the pinned clip decoder; each must match its recorded SHA-256."""
    sys.path.insert(0, str(REPO / "eval"))
    from nceval.clipframes import clip_decoder, decoder_environment
    TRAIN_DIR.mkdir(parents=True, exist_ok=True)
    for clip in TRAINING["clips"]:
        raw = TRAIN_DIR / f"{clip['name']}.yuv"
        width, height = clip["width"], clip["height"]
        if not (raw.is_file() and sha256(raw) == clip["sha256"]):
            subprocess.run([str(clip_decoder()), "-nostdin", "-v", "error", "-y",
                            "-ss", str(clip["start"]), "-i", clip["source"],
                            "-frames:v", str(TRAIN_FRAMES), "-an",
                            "-vf", f"scale={width}:{height}", "-pix_fmt", "yuv420p",
                            "-f", "rawvideo", str(raw)], check=True, env=decoder_environment())
            if raw.stat().st_size != TRAIN_FRAMES * width * height * 3 // 2:
                sys.exit(f"{raw}: not {TRAIN_FRAMES} frames of {width}x{height}")
            if sha256(raw) != clip["sha256"]:
                sys.exit(f"{raw}: SHA-256 {sha256(raw)}, the set records {clip['sha256']!r}")
            say(f"training clip {clip['name']}: {TRAIN_FRAMES} frames")
    shutil.copy2(TRAINING_SET, TRAIN_DIR / "manifest.json")
    TRAIN_ZST_DIR.mkdir(exist_ok=True)
    for clip in TRAINING_CLIPS:
        packed = TRAIN_ZST_DIR / f"{clip}.yuv.zst"
        if not packed.is_file() or packed.stat().st_mtime < (TRAIN_DIR / f"{clip}.yuv").stat().st_mtime:
            run(["zstd", "-q", "-f", "-9", str(TRAIN_DIR / f"{clip}.yuv"), "-o", str(packed)])


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("version", help="X.Y.Z")
    parser.add_argument("--commit", help="the verified commit to release (default: the "
                        "newest integration commit both verify parts passed)")
    parser.add_argument("--from", dest="start", choices=STAGES,
                        help="redo this stage and every one after it")
    parser.add_argument("--only", choices=STAGES, help="redo this stage alone")
    parser.add_argument("--pipe-clean", action="store_true",
                        help="PGO trained on one codec, to prove the plumbing")
    parser.add_argument("--real", action="store_true",
                        help="make the release: tag, landing, mirror and site (no uploads)")
    parser.add_argument("--over-budget", action="store_true",
                        help=f"run although the plan expects over {MAX_RELEASE_MINUTES} min")
    parser.add_argument("--aarch64-on", choices=("jetson", "aws"), default="jetson",
                        help="where the aarch64 PGO build and its identity check run "
                             f"(aws: a {AWS_ARM_TYPE} spot box, for when the Jetson is busy)")
    parser.add_argument("--yes-publish", action="store_true",
                        help="with --real: upload to crates.io and GitHub (owner's word only)")
    args = parser.parse_args()
    if not re.fullmatch(r"\d+\.\d+\.\d+", args.version):
        parser.error("VERSION is X.Y.Z")
    if args.yes_publish and not args.real:
        parser.error("--yes-publish needs --real")
    os.chdir(REPO)  # the coordinator's publish_public.py runs git in the working directory
    Release(args).execute()


if __name__ == "__main__":
    main()
