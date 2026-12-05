"""tools/ci/realuse_conformance.sh classifies failures (the real script, H.264 only, with
stub decoders): a decoder or our own decoder that fails, even after writing matching
output, and a decoder writing wrong pixels are stream mismatches (exit 1), whatever the
expectations; an expectation alone exits 3. Skipped without the pinned decoders, ffmpeg or
a nanocodec binary (NC_NANOCODEC_BIN, else the newest landed-commit cache build)."""

import os
import shutil
import subprocess
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[2]
SCRIPT = REPO / "tools" / "ci" / "realuse_conformance.sh"
DATA = Path(os.environ.get("NC_DATA_ROOT", Path.home() / "nanocodec-data"))
ANCHORS = Path(os.environ.get("NC_ANCHORS", DATA / "anchors" / os.uname().machine)) / "bin"
#: H.264's pinned loss expectation, and a wrong one (an expectation failure on its own).
LOSS_CASE = '"h264|--simulate-loss $LOST --bitrate 300|Inter|disposable"'
WRONG_LOSS_CASE = '"h264|--simulate-loss $LOST --bitrate 300|Key"'
RUN_TIMEOUT_SECONDS = 300


def nanocodec() -> Path | None:
    if os.environ.get("NC_NANOCODEC_BIN"):
        return Path(os.environ["NC_NANOCODEC_BIN"]) / "nanocodec"
    builds = sorted((DATA / "charts" / "builds").glob("*/nanocodec"),
                    key=lambda path: path.stat().st_mtime)
    return builds[-1] if builds else None


pytestmark = pytest.mark.skipif(
    not (ANCHORS / "ldecod").exists() or not shutil.which("ffmpeg") or nanocodec() is None,
    reason="needs the pinned JM, ffmpeg and a nanocodec binary")


def wrapper(path: Path, real: Path, after: str) -> None:
    """An executable at `path` running `real` with its arguments, then the shell `after`
    ($out is the file after -o / --output)."""
    path.write_text(
        "#!/usr/bin/env bash\n"
        'out=""; prev=""; for a in "$@"; do [[ $prev == -o || $prev == --output ]] && out=$a; '
        "prev=$a; done\n"
        f'"{real}" "$@" || exit $?\n{after}\n')
    path.chmod(0o755)


def run(tmp: Path, jm: str = "", own: str = "", wrong_expectation: bool = False):
    anchors = tmp / "anchors" / "bin"
    anchors.mkdir(parents=True)
    for tool in ANCHORS.iterdir():
        (anchors / tool.name).symlink_to(tool)
    if jm:
        (anchors / "ldecod").unlink()
        wrapper(anchors / "ldecod", ANCHORS / "ldecod", jm)
    binary = nanocodec()
    if own:
        binary = tmp / "nanocodec"
        wrapper(binary, nanocodec(), f'[[ $1 == decode ]] && {own}\nexit 0')
    script = SCRIPT
    if wrong_expectation:
        script = tmp / "tools" / "ci" / SCRIPT.name
        script.parent.mkdir(parents=True)
        text = SCRIPT.read_text()
        assert LOSS_CASE in text
        script.write_text(text.replace(LOSS_CASE, WRONG_LOSS_CASE))
    env = {**os.environ, "NANOCODEC": str(binary), "NC_ANCHORS": str(tmp / "anchors"),
           "TMPDIR": str(tmp)}
    return subprocess.run(["bash", str(script), "h264"], env=env, text=True, capture_output=True,
                          timeout=RUN_TIMEOUT_SECONDS)


FLIP_FIRST_BYTE = ('python3 -c "import sys; p = sys.argv[1]; d = bytearray(open(p, \'rb\').read()); '
                   'd[0] ^= 1; open(p, \'wb\').write(d)" "$out"')


def test_a_decoder_failing_after_writing_matching_output_is_a_mismatch(tmp_path):
    proc = run(tmp_path, jm="exit 42")
    assert proc.returncode == 1, proc.stdout[-2000:]
    assert "MISMATCH(jm exit 42)" in proc.stdout
    assert "PASS" not in proc.stdout.replace("expectations=", "")


def test_our_decoder_failing_after_matching_output_and_a_diagnostic_is_a_mismatch(tmp_path):
    """A line on the decoder's stdout once became the case's verdict, an expectation."""
    proc = run(tmp_path, own="{ echo decoder diagnostic; exit 43; }")
    assert proc.returncode == 1, proc.stdout[-2000:]
    assert "MISMATCH(own exit 43)" in proc.stdout
    assert " PASS\n" not in proc.stdout
    summary = proc.stdout.strip().splitlines()[-1]
    assert summary.startswith("realuse conformance: mismatches=") and "mismatches=0" not in summary


def test_wrong_pixels_beside_a_bad_expectation_are_a_mismatch(tmp_path):
    proc = run(tmp_path, jm=FLIP_FIRST_BYTE, wrong_expectation=True)
    assert proc.returncode == 1, proc.stdout[-2000:]
    assert "MISMATCH(jm)" in proc.stdout


def test_a_bad_expectation_alone_exits_3(tmp_path):
    proc = run(tmp_path, wrong_expectation=True)
    assert proc.returncode == 3, proc.stdout[-2000:]
    assert "FAIL(recovery frame Inter)" in proc.stdout
    assert proc.stdout.strip().splitlines()[-1].startswith("realuse conformance: mismatches=0 ")
