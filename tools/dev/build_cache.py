#!/usr/bin/env python3
"""The landed-commit binary cache: a ready CLI binary per landed commit, so measuring
an existing commit never needs a cold compile (owner, 2026-11-18: agents spent 10+
minutes on fresh-target release builds just to measure a landed commit).

    build_cache.py store COMMIT GATE_DIR [--since EPOCH]   (land.sh --verify)
    build_cache.py for [--exact] COMMIT                     (tools/dev/binary_for.sh)
    build_cache.py canonical COMMIT
    build_cache.py prune
    build_cache.py pin COMMIT [COMMIT ...]                  (an open re-judge's builds)

The cache is the builds directory (BUILDS_ROOT):
~/nanocodec-data/charts/builds/<8-hex commit>/ holds `nanocodec` (the gate build:
release code generation without LTO, the same streams), `presets/` and `COMMIT`,
written last (complete). `store` copies the binaries the post-landing verifier has
just built (no extra compile): the CLI only when its `--version` stamp is exactly
COMMIT (clean), and `nc-checkasm` when it was built after EPOCH (it has no stamp).

`for` prints the directory of COMMIT's build (use it as NC_NANOCODEC_BIN): the
build of COMMIT's canonical commit (`canonical`: the commit where its sources, the
crates, presets and manifests, last changed), when cached; else COMMIT's own; else a
cached build whose sources equal COMMIT's (the same binary; its stamp names that
build's commit); else it builds the canonical commit on the remote build box
(nc-remote, the `binary-for` worktree) and stores the result. Never a local compile.
Among the commits from the canonical one to COMMIT (all the same binary), the oldest
cached build is used, so the answer does not change as newer heads are cached.
`for --exact` skips the canonical commit (a release: its PGO build's streams are keyed
on the release commit's own stamp).

Why canonical first (2026-11-28): streams are keyed on the stamp's commit
(nceval.buildinfo.stream_identity), and 12 of the last 59 cached builds were of heads
that changed only docs or Python. Each such head re-keyed every anchor point of the
screens run on it, and needed its own aarch64 release build on the build box (5-11 min,
aws_cpu_ab.release_build) before an encode round could start. The canonical commit is
the same for every head between two source changes, so their anchors and builds are
shared. Concurrent requests for one missing build share it: the second finds it built
once the first's lock is released.

`prune` (also after every store) keeps the cache-made builds (marked CACHE_MARKER) by
last use (USED_MARKER, touched by every `for` and binary_arg): the KEEP_NEWEST most recently
used or all within KEEP_BYTES, whichever keeps more, any used in KEEP_USED_S, any a live
process runs or names, and any build named in the integration branch's results
records (docs/results, web/results/data) or holding files the cache did not write
(another tool adopted it). Builds made by the release are never touched here.

Pinned builds are never pruned either: those named in PIN_FILE (one 8-hex build name per
line, `#` comments; `build_cache.py pin COMMIT...` adds them, for an open re-judge).
"""

from __future__ import annotations

import argparse
import fcntl
import time
import os
import re
import shutil
import subprocess
import sys
import tempfile
from contextlib import contextmanager
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parents[1] / "eval"))
from nceval import heartbeat, retention, tempdirs  # noqa: E402
from nceval.buildinfo import info_of, stamp_problem  # noqa: E402

#: The build directories, under the home of each machine that keeps them.
BUILDS_ROOT = "nanocodec-data/charts/builds"
#: A build directory's CLI binary (the gate build: the release's streams, no LTO).
SCORING_BINARY = "nanocodec"
#: The shipped presets (in the crate that embeds them) and, in commits before 2026-11-15,
#: where they were.
PRESETS_PATH, OLD_PRESETS_PATH = "crates/nc-encoder/presets", "presets"
#: Everything a build directory depends on: the binary's sources and its presets. Not an
#: `:(exclude)` pathspec of the presets: git applies it to the whole list, so presets-only
#: commits were taken for the same build (2026-11-19, binary_for.sh b51ddbb40 returned
#: b9c7a6382's build). land.sh reads it to decide whether a landing changes the build.
BUILD_INPUTS = ("crates", "Cargo.toml", "Cargo.lock", "rust-toolchain.toml", ".cargo",
                OLD_PRESETS_PATH)
#: Written last into a finished build directory.
COMPLETE_MARKER = "COMMIT"


def place(source: Path, destination: Path) -> None:
    """Copy a binary into place atomically: present means complete."""
    destination.parent.mkdir(parents=True, exist_ok=True)
    partial = destination.with_name(destination.name + ".partial")
    shutil.copy2(source, partial)
    partial.rename(destination)

REPO = HERE.parents[1]
DATA = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data"))
CACHE = Path.home() / BUILDS_ROOT
#: The commit naming of a build directory (`rev-parse --short=8`).
SHORT = 8
CHECKASM_BINARY = "nc-checkasm"
#: Written by `store` beside COMMIT: this cache made the directory (prune may remove it).
CACHE_MARKER = "CACHED"
#: Touched each time a build is handed out (`for`, binary_arg): prune keeps by last use.
USED_MARKER = "LAST_USED"
OWN_FILES = {SCORING_BINARY, CHECKASM_BINARY, "presets", COMPLETE_MARKER, CACHE_MARKER,
             USED_MARKER}
#: Prune keeps the most recently used cache-made builds while either bound holds: the
#: KEEP_NEWEST newest, or all of them within KEEP_BYTES (whichever keeps more). A build is
#: ~30 MB (CLI ~25 MB, checkasm ~16 MB when present): 8 GB is ~250 builds, more than a busy
#: day's ~100 (2026-12-04: 101 directories, 2.8 GB), so nothing a day's jobs resolved goes.
#: 2026-12-04: KEEP_NEWEST = 20 by store time evicted builds jobs had resolved minutes
#: earlier; five times 4-7 measurement jobs died at launch on the missing binary.
KEEP_NEWEST = 40
KEEP_BYTES = 8 << 30
#: Never pruned when used this recently, whatever the bounds say.
KEEP_USED_S = 24 * 3600
INTEGRATION = os.environ.get("NC_LAND_TARGET", "main")
#: Results records whose naming of a build keeps it.
RECORDS = ("docs/results", "web/results/data")
#: Builds pinned by hand (`pin`): never pruned.
PIN_FILE = CACHE.parent / "builds-pins.txt"
#: Same-sources donors searched among the integration branch's last commits.
DONOR_DEPTH = 200
#: The worktree a missing build is checked out in and sent to the build box from.
REMOTE_TREE = DATA / "worktrees" / "binary-for"
NC_REMOTE = DATA / "bin" / "nc-remote"
#: A waiter for the build box says what it waits for this often; it tries this often.
WAIT_REPORT_SECONDS = 60
WAIT_POLL_SECONDS = 2
#: What a build box gate build (or a wait for one) should take, for the heartbeat (the
#: watchdog flags 1.5x): a few minutes warm.
BUILD_EXPECTED_S = 10 * 60


def git(*args: str) -> str:
    return subprocess.run(["git", "-C", str(REPO), *args], check=True, capture_output=True,
                          text=True).stdout.strip()


def short(commit: str) -> str:
    return git("rev-parse", f"--short={SHORT}", f"{commit}^{{commit}}")


def complete(directory: Path) -> bool:
    return (directory / COMPLETE_MARKER).is_file() and (directory / SCORING_BINARY).is_file()


@contextmanager
def cache_lock():
    """One writer at a time (the two verifier parts may store the same head)."""
    CACHE.mkdir(parents=True, exist_ok=True)
    with (CACHE / ".cache.lock").open("w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        yield


def install_presets(commit: str, directory: Path) -> None:
    """COMMIT's presets into `directory`/presets ."""
    moved = subprocess.run(["git", "-C", str(REPO), "cat-file", "-e", f"{commit}:{PRESETS_PATH}"],
                           capture_output=True).returncode == 0
    source = PRESETS_PATH if moved else OLD_PRESETS_PATH
    archive = subprocess.run(["git", "-C", str(REPO), "archive", commit, source], check=True,
                             capture_output=True).stdout
    staging = Path(tempfile.mkdtemp(dir=directory, prefix=".presets-"))
    subprocess.run(["tar", "-x", f"--strip-components={source.count('/') + 1}", "-C",
                    str(staging)], input=archive, check=True)
    shutil.rmtree(directory / "presets", ignore_errors=True)
    staging.rename(directory / "presets")


def store(commit: str, gate_dir: Path, since: float | None) -> Path | None:
    """Copy COMMIT's freshly built binaries from `gate_dir` into its cache directory."""
    name = short(commit)
    directory = CACHE / name
    cli = gate_dir / SCORING_BINARY
    problem = stamp_problem(info_of(cli), name) if cli.is_file() else f"no {cli}"
    checkasm = gate_dir / CHECKASM_BINARY
    fresh_checkasm = (since is not None and checkasm.is_file()
                      and checkasm.stat().st_mtime >= since)
    with cache_lock():
        if problem is None and not complete(directory):
            directory.mkdir(parents=True, exist_ok=True)
            retention.ensure_entry_marker(CACHE)
            (directory / CACHE_MARKER).touch()
            place(cli, directory / SCORING_BINARY)
            install_presets(commit, directory)
            (directory / COMPLETE_MARKER).write_text(name + "\n")
            print(f"build cache: {directory} (from {cli})")
        elif problem is not None:
            print(f"build cache: CLI of {name} not stored: {cli}: {problem}")
        if fresh_checkasm and directory.is_dir() and not (directory / CHECKASM_BINARY).exists():
            place(checkasm, directory / CHECKASM_BINARY)
            print(f"build cache: {directory / CHECKASM_BINARY}")
        prune_locked()
    return directory if complete(directory) else None


def referenced(names: list[str]) -> set[str]:
    """The names any results record on the integration branch mentions."""
    found = set()
    for name in names:
        hit = subprocess.run(["git", "-C", str(REPO), "grep", "-q", "-F", name, INTEGRATION,
                              "--", *RECORDS], capture_output=True)
        if hit.returncode == 0:
            found.add(name)
    return found


def pinned() -> set[str]:
    """Build names in PIN_FILE."""
    if not PIN_FILE.is_file():
        return set()
    return {line.split("#")[0].strip() for line in PIN_FILE.read_text().splitlines()} - {""}


def pin(commits: list[str]) -> None:
    """Add COMMITs' build names to PIN_FILE."""
    have = pinned()
    with cache_lock(), PIN_FILE.open("a") as out:
        for commit in commits:
            name = short(git("rev-parse", f"{commit}^{{commit}}"))
            if name not in have:
                out.write(f"{name}\n")
                have.add(name)


def last_use(directory: Path) -> float:
    """When the build was last stored or handed out."""
    stamps = [directory / name for name in (USED_MARKER, CACHE_MARKER, COMPLETE_MARKER)]
    return max((f.stat().st_mtime for f in stamps if f.exists()), default=0.0)


def mark_used(directory: Path) -> None:
    if directory.is_dir():
        (directory / USED_MARKER).touch()


def directory_bytes(directory: Path) -> int:
    return sum(f.stat().st_size for f in directory.rglob("*") if f.is_file())


def in_use() -> set[str]:
    """Build names a live process runs or names in its arguments (an encode running the
    binary, a job given its path): never pruned."""
    pattern = re.compile(re.escape(str(CACHE) + "/") + r"([^/\s\x00]+)")
    names = set()
    for proc in Path("/proc").iterdir():
        if not proc.name.isdigit():
            continue
        try:
            text = (proc / "cmdline").read_bytes().decode(errors="replace")
            text += "\x00" + os.readlink(proc / "exe")
        except OSError:
            continue
        names.update(pattern.findall(text))
    return names


def to_prune(made: list[Path], now: float | None = None) -> list[Path]:
    """The cache-made builds outside the keep rule (USED_MARKER, KEEP_NEWEST, KEEP_BYTES,
    KEEP_USED_S), most recently used kept first."""
    now = time.time() if now is None else now
    made = sorted(made, key=last_use, reverse=True)
    doomed, kept_bytes = [], 0
    for rank, directory in enumerate(made):
        kept_bytes += directory_bytes(directory)
        if rank < KEEP_NEWEST or kept_bytes <= KEEP_BYTES \
                or now - last_use(directory) < KEEP_USED_S:
            continue
        doomed.append(directory)
    return doomed


def prune_locked() -> None:
    made = [d for d in CACHE.iterdir() if (d / CACHE_MARKER).is_file()]
    candidates = [d for d in to_prune(made) if {p.name for p in d.iterdir()} <= OWN_FILES]
    if not candidates:
        return
    keep = referenced([d.name for d in candidates]) | pinned() | in_use()
    for directory in candidates:
        if directory.name not in keep and retention.guard(directory, "build_cache") is None:
            print(f"build cache: pruned {directory} (last used "
                  f"{time.strftime('%Y-%m-%d %H:%M', time.localtime(last_use(directory)))})")
            shutil.rmtree(directory)


def prune() -> None:
    with cache_lock():
        prune_locked()


def same_sources_donor(commit: str) -> Path | None:
    """A complete cached build of a commit whose binary COMMIT would rebuild unchanged."""
    complete_dirs = {d.name: d for d in CACHE.iterdir() if complete(d)} if CACHE.is_dir() else {}
    if not complete_dirs:
        return None
    for candidate in git("rev-list", "--first-parent", f"-n{DONOR_DEPTH}", INTEGRATION).split():
        directory = complete_dirs.get(candidate[:SHORT])
        if directory is not None and subprocess.run(
                ["git", "-C", str(REPO), "diff", "--quiet", candidate, commit, "--",
                 *BUILD_INPUTS]).returncode == 0:
            return directory
    return None


def canonical(commit: str) -> str:
    """The commit COMMIT's binary is named after: the newest first-parent commit at or
    before COMMIT that changed a build input (BUILD_INPUTS), when the inputs there equal
    COMMIT's; else COMMIT itself (both full hashes)."""
    full = git("rev-parse", f"{commit}^{{commit}}")
    changed = git("rev-list", "--first-parent", "-1", full, "--", *BUILD_INPUTS)
    if changed and changed != full and subprocess.run(
            ["git", "-C", str(REPO), "diff", "--quiet", changed, full, "--", *BUILD_INPUTS]
    ).returncode == 0:
        return changed
    return full


def holder(lock) -> str:
    lock.seek(0)
    return lock.read().strip() or "holder unknown"


def wait_for(lock) -> None:
    """flock `lock` (one checkout of the shared binary-for tree at a time), saying every
    WAIT_REPORT_SECONDS what it waits for: a silent wait looked like a hang (2026-11-27)."""
    started = last = time.monotonic()
    while True:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            return
        except BlockingIOError:
            heartbeat.current().waiting(f"the binary-for build of another request "
                                        f"({holder(lock)})", BUILD_EXPECTED_S)
        if time.monotonic() - last >= WAIT_REPORT_SECONDS:
            print(f"build cache: waiting {time.monotonic() - started:.0f} s for the build box "
                  f"build another request is making ({holder(lock)})",
                  file=sys.stderr, flush=True)
            last = time.monotonic()
        time.sleep(WAIT_POLL_SECONDS)


def remote_build(commit: str) -> Path:
    """COMMIT's gate CLI built on the build box, then stored in the cache."""
    full = git("rev-parse", f"{commit}^{{commit}}")
    lock_path = DATA / "run" / "binary-for.lock"
    lock_path.parent.mkdir(parents=True, exist_ok=True)
    with lock_path.open("a+") as lock:
        wait_for(lock)
        lock.seek(0)
        lock.truncate()
        lock.write(f"{full[:SHORT]} pid {os.getpid()} since {time.strftime('%H:%M:%S')}\n")
        lock.flush()
        if complete(CACHE / short(full)):  # a request before ours just built it
            return CACHE / short(full)
        if not (REMOTE_TREE / ".git").exists():
            git("worktree", "add", "--detach", str(REMOTE_TREE), full)
        subprocess.run(["git", "-C", str(REMOTE_TREE), "checkout", "-q", "--force", "--detach",
                        full], check=True)
        with tempdirs.temp_dir("binary-for") as fetched:
            print(f"build cache: {full[:SHORT]} not cached: building it on the build box",
                  file=sys.stderr)
            heartbeat.current().waiting(f"the build box gate build of {full[:SHORT]}",
                                        BUILD_EXPECTED_S)
            subprocess.run([str(NC_REMOTE), "run", "--worktree", str(REMOTE_TREE), "--name",
                            "binary-for", "--expect-minutes", str(BUILD_EXPECTED_S / 60),
                            "--fetch", f"target/gate/{SCORING_BINARY}",
                            "--fetch-to", fetched, "--", "cargo", "build", "--profile", "gate",
                            "--quiet", "-p", "nanocodec-cli"],
                           check=True, stdout=sys.stderr)
            directory = store(full, Path(fetched) / "target" / "gate", None)
    heartbeat.current().waiting(None)
    if directory is None:
        raise SystemExit(f"build cache: the build box's build of {full[:SHORT]} was not stored")
    return directory


def same_build_commits(commit: str) -> list[str]:
    """COMMIT's canonical commit and every first-parent commit after it up to COMMIT,
    oldest first: they all build COMMIT's binary."""
    full = git("rev-parse", f"{commit}^{{commit}}")
    named = canonical(full)
    later = git("rev-list", "--first-parent", "--reverse", f"{named}..{full}").split() \
        if named != full else []
    return [named, *later]


def resolve(commit: str, exact: bool = False) -> tuple[Path | None, str]:
    """(the cached build `for` returns, or None when it must be built; the commit that
    build is or will be named after: its stamp, which aws_measure's aarch64 twin needs). Not exact: the OLDEST cached build among
    `same_build_commits`, so the answer stays the same as newer heads are cached (their
    streams' keys and their aarch64 twins with it); else a same-sources donor; else the
    canonical commit, to be built."""
    full = git("rev-parse", f"{commit}^{{commit}}")
    candidates = [full] if exact else same_build_commits(full)
    for candidate in candidates:
        if complete(CACHE / short(candidate)):
            return CACHE / short(candidate), candidate
    donor = None if exact else same_sources_donor(full)
    if donor is not None:
        return donor, git("rev-parse", f"{(donor / COMPLETE_MARKER).read_text().strip()}^{{commit}}")
    return None, candidates[0]


def cached_build(commit: str) -> Path | None:
    """COMMIT's cached build directory (as `for`), marked used; None when it is not cached
    (never built here: a caller that cannot wait takes its own fallback)."""
    with cache_lock():
        directory, _ = resolve(commit)
        if directory is not None:
            mark_used(directory)
    return directory


def binary_for(commit: str, exact: bool = False) -> Path:
    """COMMIT's build directory (module doc: `for`), marked used (prune keeps by last use).
    Any commit: a branch's unlanded one is built and cached like a landed one."""
    with cache_lock():  # resolved and marked in one step: no prune between
        directory, named = resolve(commit, exact)
        if directory is not None:
            mark_used(directory)
    if directory is None:
        directory = remote_build(named)
        mark_used(directory)
    if directory.name != short(commit):
        print(f"build cache: {short(commit)} builds the same binary as {directory.name}: "
              f"using it", file=sys.stderr)
    return directory


def binary_arg(text: str) -> Path:
    """A tool's binary argument, resolved at launch: an existing file as it is (marked used
    when it is a cached build); a cached build's path that has gone, rebuilt in place
    (`for --exact` of its commit); a commit, its build's CLI (`for`). Anything else stops
    with what to pass instead (2026-12-04: tools crashed on pruned cache paths)."""
    path = Path(text).expanduser()
    if path.is_file():
        if path.parent.parent == CACHE:
            mark_used(path.parent)
        return path
    absolute = path.absolute()
    if absolute.parent.parent == CACHE and absolute.name in (SCORING_BINARY, CHECKASM_BINARY):
        try:
            commit = git("rev-parse", f"{absolute.parent.name}^{{commit}}")
        except subprocess.CalledProcessError:
            commit = ""
        if commit:
            print(f"build cache: {absolute} is gone: rebuilding {commit[:SHORT]}",
                  file=sys.stderr)
            built = binary_for(commit, exact=True) / absolute.name
            if built.is_file():
                return built
    if "/" not in text:
        try:
            git("rev-parse", "--verify", "--quiet", f"{text}^{{commit}}")
        except subprocess.CalledProcessError:
            pass
        else:
            return binary_for(text) / SCORING_BINARY
    raise SystemExit(f"no binary {text}: pass a commit instead (this tool takes one, or "
                     f"`$(tools/dev/binary_for.sh COMMIT)/{SCORING_BINARY}`): "
                     "binary_for.sh returns the cached build or builds it on the build box")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = parser.add_subparsers(dest="command", required=True)
    stored = sub.add_parser("store", help="copy a just-built COMMIT's binaries into the cache")
    stored.add_argument("commit")
    stored.add_argument("gate_dir", type=Path, help="the target's gate profile directory")
    stored.add_argument("--since", type=float,
                        help="epoch: copy nc-checkasm only if built after it")
    found = sub.add_parser("for", help="print COMMIT's build directory (build on the box if missing)")
    found.add_argument("commit")
    found.add_argument("--exact", action="store_true",
                       help="COMMIT's own build, never its canonical commit's (a release)")
    named = sub.add_parser("canonical", help="print the commit COMMIT's binary is named after")
    named.add_argument("commit")
    sub.add_parser("prune", help="drop old cache-made builds")
    pins = sub.add_parser("pin", help="never prune these commits' builds (an open re-judge)")
    pins.add_argument("commit", nargs="+")
    args = parser.parse_args()
    if args.command == "store":
        store(args.commit, args.gate_dir, args.since)
    elif args.command == "for":
        print(binary_for(args.commit, args.exact))
    elif args.command == "canonical":
        print(canonical(args.commit))
    elif args.command == "pin":
        pin(args.commit)
    else:
        prune()


if __name__ == "__main__":
    with heartbeat.current():  # its waits show (watchdog), a failure alerts
        main()
