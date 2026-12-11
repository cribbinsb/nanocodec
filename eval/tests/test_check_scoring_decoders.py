"""tools/ci/check_scoring_decoders.py: an ffmpeg decode outside the allowlist fails landing."""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "ci"))
import check_scoring_decoders as check  # noqa: E402


def module(root: Path, relative: str, text: str) -> None:
    path = root / relative
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)


def test_an_ffmpeg_decode_command_is_found_and_a_docstring_is_not(tmp_path):
    module(tmp_path, "tools/bench/new_scorer.py",
           '"""Decodes without ffmpeg."""\n\n\ndef decode(s):\n'
           '    """Never ffmpeg."""\n    return ["ffmpeg", "-i", s]\n')
    found = check.problems(tmp_path)
    assert len(found) == 1 and "new_scorer.py:6 (decode)" in found[0]


def test_an_allowed_function_passes(tmp_path, monkeypatch):
    module(tmp_path, "tools/bench/probe.py", 'def sizes(s):\n    return ["ffprobe", s]\n')
    monkeypatch.setitem(check.ALLOWED, ("tools/bench/probe.py", "sizes"), check.PROBE)
    assert check.problems(tmp_path) == []


def test_the_repository_passes():
    assert check.problems() == []
