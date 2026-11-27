"""The data every build box must hold for the checks that run there, checked on each
`nc-remote run` and restored from the PC when it is missing (tools/dev/nc_remote.py).

Two sets, both mirrored from the PC under the same path below the box's home:
- the standard decoders and other anchor tools (ANCHORS, `anchors/x86_64/bin`): the
  landing conformance check decodes with them;
- the conformance corpora the tests verify decodes through the browser module
  (CORPUS_SUITES, tools/ci/wasm_conformance.sh), each stream with its manifest's SHA-256.
  H.264's corpus goes up with every tests verify instead (tools/dev/land.sh verify_part).

Why this exists: the docs said the baked AMI held both, but every box launched on
2026-11-27 (three spot replacements) had neither; the tests verify failed with "corpus
incomplete" from 2026-11-25 and the streams verify with a missing ffmpeg-decode, and both
read as routine verify failures. Restoring from the PC is the measured cheap path: all
four corpora (975 streams, ~760 MB) went up in 12 s on 2026-11-27. Fetching them on the
box from the ITU and Google mirrors (tools/dev/conformance_fetch.py) is not a substitute:
vvc_conformance_fetch.py keeps only the 8-bit Main streams, not the vvc-v1 manifest's 272.

Cost when present: the PC stats the ~1000 files and hashes the anchors (~0.1 s), and one
SSH call stats them on the box. The box hashes everything (~1 GB) only once per expected
set (a marker named by the set's digest), so a new box, or a changed anchor or manifest,
is checked in full.
"""

from __future__ import annotations

import hashlib
import json
import sys
from dataclasses import asdict, dataclass
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "ci"))
import conformance  # noqa: E402  (tools/ci: the suites' manifests and stream directories)

#: The anchor tools' directory, the same path under both homes.
ANCHORS = Path.home() / "nanocodec-data/anchors/x86_64/bin"
#: The corpora wasm_conformance.sh requires besides H.264 (conformance.py SUITES names).
CORPUS_SUITES = ("hevc-v1", "vvc-v1", "av1-libaom", "vp9-libvpx")
#: The line that marks a missing environment, not a failing check (tools/dev/land.sh
#: reports a verify whose log has it as ENVIRONMENT INCOMPLETE).
INCOMPLETE = "ENVIRONMENT INCOMPLETE"
#: nc-remote's exit status when `--require-data` finds the box's data incomplete
#: (EX_TEMPFAIL: the check did not run).
INCOMPLETE_EXIT = 75


@dataclass(frozen=True)
class Expected:
    """One file the box must hold: its path below the home, size and SHA-256 (the
    manifest's for a stream, the PC copy's for an anchor), and what restores the PC copy
    when that is missing too."""
    path: str
    size: int
    sha256: str
    source: str
    #: A working link of the box's own under this name is accepted (anchors/x86_64/bin/
    #: clang-format -> the box's venv, which a sync must not replace).
    own_link_ok: bool = False


def sha256(path: Path) -> str:
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def home_relative(path: Path) -> str:
    return str(path.relative_to(Path.home()))


def anchor_files() -> list[Expected]:
    """Every tool in the PC's anchors directory, as the box gets it (a link as its target)."""
    hint = "tools/anchors/build_anchors.sh on the PC"
    return [Expected(home_relative(path), path.stat().st_size, sha256(path), hint,
                     own_link_ok=path.is_symlink())
            for path in sorted(ANCHORS.iterdir()) if path.exists()]


def corpus_files() -> tuple[list[Expected], list[str]]:
    """Every manifest stream of CORPUS_SUITES, and the ones the PC lacks as well."""
    files, absent = [], []
    for suite in CORPUS_SUITES:
        _, manifest, streams = conformance.SUITES[suite]
        data = json.loads(manifest.read_text())
        hint = f"tools/dev/conformance_fetch.py --suite {suite} on the PC"
        for entry in data["streams"] if isinstance(data, dict) else data:
            path = streams / entry["bitstream"]
            if not path.is_file():
                absent.append(f"{home_relative(path)}: missing on the PC too ({hint})")
                continue
            files.append(Expected(home_relative(path), path.stat().st_size, entry["sha256"],
                                  hint))
    return files, absent


def expected_files() -> tuple[list[Expected], list[str]]:
    """What the box must hold, and what of it cannot be restored (missing on the PC)."""
    corpora, absent = corpus_files()
    return anchor_files() + corpora, absent


def digest(files: list[Expected]) -> str:
    """The expected set's identity: the box's full-check marker is named by it."""
    text = json.dumps([asdict(f) for f in files], sort_keys=True)
    return hashlib.sha256(text.encode()).hexdigest()[:16]


def check_request(files: list[Expected], full: bool) -> bytes:
    """The input of nc_remote_data_check.py on the box."""
    return json.dumps({"digest": digest(files), "full": full,
                       "files": [asdict(f) for f in files]}).encode()


def check_script() -> str:
    return (HERE / "nc_remote_data_check.py").read_text()


def report(problems: list[str]) -> str:
    """The loud message naming what is missing, one line per file (at most `shown`)."""
    shown = 20
    lines = [f"{INCOMPLETE} on the build box: {len(problems)} files the checks need are "
             "missing or wrong, and restoring them from the PC did not fix it:"]
    lines += [f"  {p}" for p in problems[:shown]]
    if len(problems) > shown:
        lines.append(f"  ... and {len(problems) - shown} more")
    return "\n".join(lines)
