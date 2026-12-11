#!/usr/bin/env python3
"""Whether two nanocodec builds encode every shipped preset of every codec identically.

The proof an exact refactor needs (docs/PROCEDURES.md "Exact changes"): for each
codec, its Default (`medium`) and every `presets/<codec>/*.toml` (built into each
binary; `l2-` / `l3-` files coded with `--scalability L2T1` / `L3T1`),
on three 720p clips (crowd, static, pan), in CBR at two rates (short
key period, so key frames and their rate-control paths recur) and at fixed QP,
the two builds' streams are compared by SHA-256. Streams are written to a
temporary directory and deleted as soon as they are hashed; no YUVs are written.

    python3 tools/dev/preset_identity.py OLD_BINARY NEW_BINARY [--codecs h264,av1]
        [--frames N] [--jobs N] [--old-names] [--renamed OLD=NEW ...] [--added STEM ...]
        [--clip-dir DIR]

`--old-names`: OLD_BINARY predates the speed ladder (2026-11-15) and is given
each preset by its codec-prefixed name (`h264-fastest` for H.264 `veryfast`,
`av1-svc3-fast` for AV1 `--scalability L3T1 --preset fast`).

`--renamed OLD=NEW` (repeatable): a rung renamed between the builds (2026-11-21:
`slow=slower`); OLD_BINARY codes the new tree's NEW file under its OLD name. A new
tree's file named OLD is then a rung OLD_BINARY does not have: it is listed as new,
not compared, and the count of checked encodes leaves it out.

`--added STEM` (repeatable): a rung the new tree adds (`slow`, 2026-11-21) is listed as
new and not compared, as above.

`--old-env K=V` / `--new-env K=V` (repeatable): environment for one side only. With the
same binary on both sides this checks that DSP tiers code identical streams
(tools/ci/isa_identity.sh: `NC_DSP_ISA=scalar` against `avx2`, `avx2` against `avx512`;
`neon` on aarch64), which every timing machine relies on (docs/benchmark-procedure.md).

`--strip-metadata`: each stream loses its SEI NAL units and metadata OBUs
(`nceval.streamstrip`, as the benchmark strips every encoder's) before it is
hashed, so a change that adds or alters only informative units (the encoder
information message) is shown to leave the picture data identical; the bytes
removed are summed per codec and side. `--new-param NAME=VALUE` (repeatable)
adds `--param NAME=VALUE` to NEW_BINARY's encodes only (e.g.
`stream.encoder_info=0`), `--old-param` to OLD_BINARY's: with the same binary on
both sides, a switch that must not change streams is checked
(`analysis.row_pipeline` 0 against 1).

`--new-recon-read`: NEW_BINARY's encodes also write the display reconstruction (to
`/dev/null`), so the encoder is told its reconstruction is read
(`Encoder::set_reconstruction_read`). With the same binary on both sides this checks
that streams do not depend on whether the caller reads the reconstruction (unseen
frames skip work only the reconstruction shows).

`--clip-dir`: where the clips are (`<clip>.yuv`, 1280x720 I420), for a machine
without the PC's clip sets (the Jetson keeps crowd_mot17_09 in clips/quick).
A clip missing there is left out, and the count of checked encodes says so.

Exit status 0 when every stream is identical, 1 otherwise (the differing
encodes are listed).

It runs on the build box by default (owner, 2026-11-21: the PC carries no material
compute): `nc-remote run` syncs this tree, both builds and the clips, runs it there
with `--local`, and prints its output; `--local` runs it here.

Stream hashes are cached by content (tools/dev/preset_identity_cache.py: binary bytes,
arguments, the clip bytes read, environment, CPU, strip flag), so only encodes never
made before run: the base side of a landed commit is encoded once. The cache travels
to the build box and back (`--data` / `--fetch`). `--no-cache` encodes everything.

`--changed-only`: when both builds carry clean commit stamps, only the codecs the
landing conformance's crate-graph plan names for `git diff OLD NEW`
(tools/dev/land_scope.py `conformance`) are checked; a dirty or unstamped build, or a
commit this repository lacks, checks every codec, with the reason printed. When the
two sides also differ in anything but the commit (`--old-param`/`--new-param`,
`--old-env`/`--new-env`, `--new-recon-read`), the commits cannot say which codecs that
difference reaches: every requested codec is checked, and the reason printed (external
review 2026-12-04: the same clean build on both sides with a `--new-param` printed
"0/0 streams identical" and exit 0 without coding a stream). A run that checks no stream
is a failure (exit 1), unless `--allow-empty` (then its last line says nothing was checked).
"""

from __future__ import annotations

import argparse
import hashlib
import os
import contextlib
import io
import re
import shlex
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "eval"))
from nceval import buildinfo, streamstrip, tempdirs  # noqa: E402
from nceval.codecs import Codec  # noqa: E402

sys.path.insert(0, str(Path(__file__).resolve().parent))
import land_scope  # noqa: E402
import preset_identity_cache as cache  # noqa: E402

REPO = Path(__file__).resolve().parents[2]
NC_REMOTE = Path.home() / "nanocodec-data/bin/nc-remote"
#: Set in every nc-remote job (tools/dev/nc_remote_job.py).
ON_BUILD_BOX_ENV = "NC_REMOTE_BOX"
CLIP_DIR = Path.home() / "nanocodec-data/clips/main"
#: One clip per motion regime the engine branches on (moving crowd, fixed camera, pan).
CLIPS = ("crowd_mot17_09", "static_otw_homes390", "pan_bdd_00c12bd0")
WIDTH, HEIGHT, FPS = 1280, 720, 30
CODECS = ("h264", "hevc", "vvc", "av1", "vp9", "av2")
#: Rate-controlled modes (kbps, key period) and the fixed-QP mode's quantizer.
CBR_MODES = ((300, 300), (1200, 20))
FIXED_QP = 32


#: The codec-prefixed name each ladder rung had before the ladder (2026-11-15).
OLD_RUNG_NAMES = {"fast": "fast", "faster": "faster", "veryfast": "fastest"}
#: The codec-prefixed name of each layered file before the ladder.
OLD_LAYERED_NAMES = {"l2-medium": "svc", "l2-fast": "svc-fast", "l3-medium": "svc3",
                     "l3-fast": "svc3-fast"}

#: Its expected wall time on the build box (nceval.launch): 82 runs to 2026-11-28 took
#: p90 5.2 min, max 14.7.
REMOTE_EXPECT_MINUTES = 8
#: Pace target for a first answer (CLAUDE.md "Pace targets").
PACE_BUDGET_S = 120
#: The last line of every run (tools/release/release.py reads it).
RESULT_LINE = re.compile(r"\d+/\d+ streams identical")


def binary_arg(text: str) -> Path:
    """A binary argument resolved at launch: a path, or a commit (built when missing);
    build_cache.binary_arg. Imported here only: the box runs this tool on paths."""
    import build_cache  # beside this file
    return build_cache.binary_arg(text)

def preset_args(stem: str | None) -> list[str]:
    """The CLI arguments of one preset file (None: medium, the Default)."""
    if stem is None:
        return []
    layers, _, speed = stem.rpartition("-")
    scalability = ["--scalability", f"{layers.upper()}T1"] if layers else []
    return [*scalability, "--preset", speed]


def old_preset_args(codec: str, stem: str | None) -> list[str]:
    """The same preset's arguments for a build from before the ladder."""
    if stem is None:
        return []
    old = OLD_LAYERED_NAMES.get(stem) or OLD_RUNG_NAMES[stem]
    return ["--preset", f"{codec}-{old}"]


def renamed_stem(stem: str | None, renamed: dict[str, str]) -> str | None:
    """The stem OLD_BINARY knows the new tree's `stem` by (`--renamed`), layers kept."""
    if stem is None:
        return None
    layers, dash, speed = stem.rpartition("-")
    old = {new: old for old, new in renamed.items()}.get(speed, speed)
    return f"{layers}{dash}{old}"


def presets(codec: str, preset_dir: Path) -> list[str | None]:
    """Default (None) and every shipped preset file of `codec` by stem."""
    names = sorted(p.stem for p in (preset_dir / codec).glob("*.toml"))
    return [None, *names]


def commands(codec: str, preset: list[str], frames: int,
             clip_dir: Path = CLIP_DIR) -> list[tuple[str, list[str]]]:
    """(label, arguments) of every checked encode of one preset (its CLI arguments)."""
    base = ["encode", "--codec", codec, "--width", str(WIDTH), "--height", str(HEIGHT),
            "--fps", str(FPS), "--frames", str(frames), *preset]
    out = []
    for clip in (c for c in CLIPS if (clip_dir / f"{c}.yuv").is_file()):
        src = ["--input", str(clip_dir / f"{clip}.yuv")]
        for kbps, period in CBR_MODES:
            out.append((f"{clip} cbr{kbps}/k{period}", base + src + [
                "--bitrate", str(kbps), "--buffer-ms", "1000", "--intra-period", str(period)]))
        out.append((f"{clip} qp{FIXED_QP}", base + src + ["--qp", str(FIXED_QP),
                                                          "--intra-period", "300"]))
    return out


def stream_hash(binary: Path, args: list[str], work: Path,
                env: dict[str, str] | None = None,
                strip: Codec | None = None) -> tuple[str, int]:
    """SHA-256 of the stream `binary` encodes with `args` (and `env` added), or the
    failure, and the bytes `strip` removed (its SEI / metadata units, before hashing)."""
    out = Path(tempfile.mkstemp(dir=work, suffix=".bin")[1])
    try:
        cmd = [str(binary), *args, "--output", str(out)]
        run = subprocess.run(cmd, capture_output=True, text=True, stdin=subprocess.DEVNULL,
                             env={**os.environ, **(env or {})})
        if run.returncode:
            return "FAILED: " + run.stderr.strip()[-200:], 0
        removed = streamstrip.strip(out, strip) if strip else 0
        return hashlib.sha256(out.read_bytes()).hexdigest(), removed
    finally:
        out.unlink(missing_ok=True)


class Encoder:
    """One side's encodes: its binary and environment, through its stream cache (None:
    every encode runs). Counts the encodes run and the cache hits."""

    def __init__(self, binary: Path, env: dict[str, str], store: cache.StreamCache | None,
                 clips: cache.ClipHashes, cpu: str):
        self.binary, self.env, self.store, self.clips, self.cpu = binary, env, store, clips, cpu
        self.run = self.cached = 0

    def hash(self, args: list[str], work: Path, strip: Codec | None) -> tuple[str, int]:
        key = (cache.encode_key(args, self.env, strip is not None, self.clips, self.cpu)
               if self.store else None)
        hit = self.store.get(key) if self.store else None
        if hit:
            self.cached += 1
            return hit
        self.run += 1
        result = stream_hash(self.binary, args, work, self.env, strip)
        if self.store:
            self.store.put(key, result)
        return result


def codecs_for_paths(changed: list[str]) -> list[str]:
    """The codecs whose streams a change of `changed` can reach: the landing
    conformance's crate-graph plan (land_scope `conformance`), [] for none."""
    with contextlib.redirect_stderr(io.StringIO()):
        plan = land_scope.plan_for_paths(REPO, changed)
    line = next(x for x in plan.splitlines() if x.startswith("conformance "))
    named = line.split()[1:]
    return [] if named == ["0"] else list(CODECS) if named == ["all"] else named


def changed_codecs(old: Path, new: Path, codecs: list[str]) -> tuple[list[str], str]:
    """`codecs` cut to those the commits between the builds can reach (`--changed-only`),
    and why; all of them when the builds' commits are not both known and clean."""
    infos = [buildinfo.info_of(b) for b in (old, new)]
    unclean = [i["binary"] for i in infos if not i["commit"] or i["dirty"]]
    if unclean:
        return codecs, f"all codecs: {', '.join(unclean)} not built from a clean commit"
    diff = subprocess.run(["git", "-C", str(REPO), "diff", "--name-only", "--no-renames",
                           infos[0]["commit"], infos[1]["commit"]],
                          capture_output=True, text=True)
    if diff.returncode:
        return codecs, f"all codecs: git diff failed ({diff.stderr.strip()[-200:]})"
    reach = codecs_for_paths([x for x in diff.stdout.splitlines() if x])
    kept = [c for c in codecs if c in reach]
    span = f"{infos[0]['commit'][:10]}..{infos[1]['commit'][:10]}"
    skipped = [c for c in codecs if c not in kept]
    why = (f"{span} reaches {', '.join(kept) or 'no codec'} (land_scope conformance); "
           f"skipped {', '.join(skipped) or 'none'}")
    return kept, why


def side_differences(a: argparse.Namespace) -> list[str]:
    """The options by which the two sides differ beyond their commits (`--changed-only`
    cannot narrow those)."""
    named = {"--old-param": a.old_param, "--new-param": a.new_param, "--old-env": a.old_env,
             "--new-env": a.new_env, "--new-recon-read": a.new_recon_read}
    return [name for name, value in named.items() if value]


def nothing_checked(why: str, allow_empty: bool) -> int:
    """No stream was compared: an error unless `--allow-empty`."""
    if allow_empty:
        print(f"nothing checked ({why}; --allow-empty)")
        return 0
    print(f"refused: nothing checked ({why}): no stream was compared, so this is not a "
          f"pass (--allow-empty accepts it)")
    return 1


def pace_line(seconds: float, encoders: list[Encoder]) -> str:
    run, cached = sum(e.run for e in encoders), sum(e.cached for e in encoders)
    return (f"pace: preset_identity took {seconds:.0f} s, budget {PACE_BUDGET_S} s "
            f"(first answer); encodes run {run}, cached {cached}")


def on_build_box(a: argparse.Namespace) -> int:
    """This check on the build box: the tree, both builds and the clips go up
    (nc-remote run --sync / --clip), the same command runs there with --local."""
    builds = [a.old.resolve(), a.new.resolve()]
    if not all(b.is_relative_to(Path.home()) for b in builds):
        raise SystemExit("the builds must be under ~ to go to the build box (or --local)")
    clips = [a.clip_dir.resolve() / f"{clip}.yuv" for clip in CLIPS]
    box = lambda path: "$HOME/" + str(path.relative_to(Path.home()))
    command = ["python3", "tools/dev/preset_identity.py", box(builds[0]), box(builds[1]),
               "--codecs", a.codecs, "--frames", str(a.frames), "--jobs", str(a.jobs),
               "--clip-dir", box(a.clip_dir.resolve()), "--local",
               *(["--old-names"] if a.old_names else []),
               *[x for r in a.renamed for x in ("--renamed", r)],
               *[x for r in a.added for x in ("--added", r)],
               *[x for e in a.old_env for x in ("--old-env", e)],
               *[x for e in a.new_env for x in ("--new-env", e)],
               *[x for p in a.old_param for x in ("--old-param", p)],
               *[x for p in a.new_param for x in ("--new-param", p)],
               *(["--strip-metadata"] if a.strip_metadata else []),
               *(["--new-recon-read"] if a.new_recon_read else []),
               *(["--no-cache"] if a.no_cache else []),
               *(["--allow-empty"] if a.allow_empty else [])]
    print("preset_identity on the build box (nc-remote; --local runs it here)", flush=True)
    # The stream cache goes up as it is and comes back to the same place under ~.
    store = [] if a.no_cache else ["--data", str(cache.CACHE_DIR), "--fetch",
                                   "~/" + str(cache.CACHE_DIR.relative_to(Path.home()))]
    cache.CACHE_DIR.mkdir(parents=True, exist_ok=True)
    began = time.monotonic()
    job = subprocess.Popen([str(NC_REMOTE), "run", "--worktree", str(REPO),
                            "--expect-minutes", str(REMOTE_EXPECT_MINUTES),
                            "--name", f"preset-identity-{REPO.name}",
                            *[x for b in builds for x in ("--sync", str(b))],
                            *[x for c in clips if c.is_file() for x in ("--clip", str(c))],
                            *store,
                            "--", " ".join(shlex.quote(x) if not x.startswith("$HOME") else
                                           f'"{x}"' for x in command)],
                           stdout=subprocess.PIPE, text=True)
    result = None
    for line in job.stdout:
        print(line, end="", flush=True)
        result = line.strip() if RESULT_LINE.fullmatch(line.strip()) else result
    status = job.wait()
    if not a.no_cache:
        cache.prune()  # the fetch adds, never removes: keep the PC's copy capped too
    print(f"pace: preset_identity took {time.monotonic() - began:.0f} s wall on the build "
          f"box with sync and fetch, budget {PACE_BUDGET_S} s (first answer)")
    if result:
        print(result)  # still the last line, after nc-remote's own (release.py reads it)
    return status


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("old", type=binary_arg, help="a binary, or a commit (binary_for.sh)")
    ap.add_argument("new", type=binary_arg, help="a binary, or a commit (binary_for.sh)")
    ap.add_argument("--codecs", default=",".join(CODECS))
    ap.add_argument("--frames", type=int, default=45)
    ap.add_argument("--jobs", type=int, default=8)
    ap.add_argument("--old-names", action="store_true",
                    help="OLD_BINARY takes the presets' names from before the ladder")
    ap.add_argument("--renamed", action="append", default=[], metavar="OLD=NEW",
                    help="a rung renamed between the builds: OLD_BINARY codes NEW as OLD")
    ap.add_argument("--added", action="append", default=[], metavar="STEM",
                    help="a rung the new tree adds: listed, not compared")
    ap.add_argument("--old-env", action="append", default=[], metavar="K=V",
                    help="environment for OLD_BINARY's encodes only (e.g. NC_DSP_ISA=scalar)")
    ap.add_argument("--new-env", action="append", default=[], metavar="K=V",
                    help="environment for NEW_BINARY's encodes only")
    ap.add_argument("--old-param", action="append", default=[], metavar="NAME=VALUE",
                    help="--param NAME=VALUE on OLD_BINARY's encodes only")
    ap.add_argument("--new-param", action="append", default=[], metavar="NAME=VALUE",
                    help="a --param for NEW_BINARY's encodes only")
    ap.add_argument("--strip-metadata", action="store_true",
                    help="strip SEI / metadata units (nceval.streamstrip) before hashing")
    ap.add_argument("--new-recon-read", action="store_true",
                    help="NEW_BINARY's encodes read the reconstruction (--display-recon)")
    ap.add_argument("--clip-dir", type=Path, default=CLIP_DIR,
                    help="the clips' directory (default: the PC's main set)")
    ap.add_argument("--local", action="store_true",
                    help="encode here (default: on the build box, nc-remote)")
    ap.add_argument("--no-cache", action="store_true",
                    help="encode every stream (default: reuse content-keyed stream hashes)")
    ap.add_argument("--changed-only", action="store_true",
                    help="only the codecs the commits between the builds can reach")
    ap.add_argument("--allow-empty", action="store_true",
                    help="exit 0 when no stream is compared (default: an error)")
    a = ap.parse_args(argv)
    if a.changed_only:
        differ = side_differences(a)
        if differ:
            print(f"--changed-only: every requested codec ({a.codecs}): the sides also differ "
                  f"in {', '.join(differ)}, which the commits cannot scope", flush=True)
        else:
            kept, why = changed_codecs(a.old, a.new, a.codecs.split(","))
            print(f"--changed-only: {why}", flush=True)
            if not kept:
                return nothing_checked("--changed-only: no requested codec is reached",
                                       a.allow_empty)
            a.codecs = ",".join(kept)
    if not a.local and not os.environ.get(ON_BUILD_BOX_ENV):
        return on_build_box(a)
    began = time.monotonic()

    renamed = dict(r.split("=", 1) for r in a.renamed)
    old_env = dict(e.split("=", 1) for e in a.old_env)
    new_env = dict(e.split("=", 1) for e in a.new_env)
    jobs = []  # (name, old arguments, new arguments)
    added = []  # new rungs OLD_BINARY does not have (`--renamed`, `--added`)
    new_rungs = {*renamed, *a.added}
    for codec in a.codecs.split(","):
        for stem in presets(codec, REPO / "crates/nc-encoder/presets"):
            if stem is not None and stem.rpartition("-")[2] in new_rungs:
                added.append(f"{codec} {stem}")
                continue
            old_stem = renamed_stem(stem, renamed)
            old_args = old_preset_args(codec, old_stem) if a.old_names else preset_args(old_stem)
            old_params = [x for p in a.old_param for x in ("--param", p)]
            old = commands(codec, [*old_args, *old_params], a.frames, a.clip_dir)
            new_params = [x for p in a.new_param for x in ("--param", p)]
            if a.new_recon_read:
                new_params += ["--display-recon", os.devnull]
            new = commands(codec, [*preset_args(stem), *new_params], a.frames, a.clip_dir)
            for (label, o), (_, n) in zip(old, new):
                jobs.append((f"{codec} {stem or 'medium'} {label}", o, n, codec))
    clips, cpu = cache.ClipHashes(), cache.cpu_identity()
    stores = {} if a.no_cache else {b: cache.StreamCache(b) for b in {a.old, a.new}}
    old_side = Encoder(a.old, old_env, stores.get(a.old), clips, cpu)
    new_side = Encoder(a.new, new_env, stores.get(a.new), clips, cpu)
    with tempdirs.temp_dir("preset-identity") as tmp:
        work = Path(tmp)
        with ThreadPoolExecutor(a.jobs) as pool:
            strip = (lambda codec: Codec(codec)) if a.strip_metadata else (lambda _: None)
            old = pool.map(lambda j: old_side.hash(j[1], work, strip(j[3])), jobs)
            new = pool.map(lambda j: new_side.hash(j[2], work, strip(j[3])), jobs)
            hashed = list(zip(jobs, old, new))
    for store in stores.values():
        store.save()
    if stores:
        cache.prune()
    pairs = [(job, o, n) for job, (o, _), (n, _) in hashed]
    if a.strip_metadata:
        for codec in a.codecs.split(","):
            sides = [sum(r[side][1] for r in hashed if r[0][3] == codec) for side in (1, 2)]
            print(f"{codec}: metadata bytes stripped old {sides[0]}, new {sides[1]}")
    if not pairs:
        return nothing_checked(f"no clip of {', '.join(CLIPS)} in {a.clip_dir}", a.allow_empty)
    differ = [(job[0], o, n) for job, o, n in pairs if o != n or o.startswith("FAILED")]
    for name, o, n in differ:
        print(f"DIFF {name}: {o[:16]} vs {n[:16]}")
    if added:
        print(f"new rungs, not compared: {', '.join(added)}")
    print(pace_line(time.monotonic() - began, [old_side, new_side]))
    print(f"{len(pairs) - len(differ)}/{len(pairs)} streams identical")
    return 1 if differ else 0


if __name__ == "__main__":
    sys.exit(main())
