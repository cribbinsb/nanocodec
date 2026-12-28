#!/usr/bin/env python3
"""No scoring or evaluation path decodes a coded stream with ffmpeg (owner, 2026-12-10).

A scored stream is decoded by the scorer's one decoder choice (tools/bench/score.py `decode`:
our decoder, the codec's standard decoder for a stream ours refuses; NVDEC inside the scorer
once it lands), never by ffmpeg or ffprobe. This check reads every Python module under
tools/bench, eval/nceval and tools/dev and fails on any string literal naming ffmpeg or ffprobe
outside ALLOWED: the functions that use them for something other than a scored decode, each
with its reason (source-material reads, demux/probe of packets and flags, conformance
cross-checks, the CTC lens's conformance table). Docstrings and comments are not code and are
not read. A new entry needs a reason a reviewer can check.

    python3 tools/ci/check_scoring_decoders.py
"""

from __future__ import annotations

import ast
import re
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
ROOTS = ("tools/bench", "eval/nceval", "tools/dev")
FFMPEG = re.compile(r"\bff(mpeg|probe)\b")

SOURCE = "reads source material (a container or raw clip we cannot read otherwise), not a coded stream"
PROBE = "demux/probe only (packet sizes, key flags, stream info): decodes no picture"
CONFORMANCE = ("conformance cross-check: a second standard decoder's pictures compared with the "
               "encoder's; nothing scored from it")
FILTER = "ffmpeg as a filter on source or decoded pictures (scaling, XPSNR), not a decoder"
TOOLING = "build, timing or speed-measurement tooling of decoders; scores nothing"
NAME = "a tool name in a table or label, not a decode command"

#: (module, function or class) -> why its ffmpeg/ffprobe use is not a scored decode.
ALLOWED: dict[tuple[str, str], str] = {
    ("tools/bench/score.py", "frame_bytes"): PROBE,
    ("tools/bench/history_verify.py", "keyframes"): PROBE,
    ("eval/nceval/ctc/plan.py", "<module>"): NAME + " (the lens excludes it from scoring)",
    ("tools/bench/localscore.py", "<module>"): SOURCE,
    ("tools/bench/localscore.py", "run_pass"): SOURCE,
    ("tools/bench/fleet.py", "<module>"): NAME,
    ("tools/bench/preview_decoders.py", "*"): TOOLING,
    ("tools/bench/stored/run.py", "mkv_sizes"): PROBE,
    ("tools/bench/stored/run.py", "prepare"): SOURCE,
    ("eval/nceval/framestats.py", "*"): PROBE,
    ("eval/nceval/refresh_loss.py", "_decoder_commands"): CONFORMANCE
    + " (decoding on past a lost frame, the landing conformance's refreshloss case)",
    ("eval/nceval/clipframes.py", "*"): SOURCE,
    ("eval/nceval/sourcetime.py", "*"): SOURCE,
    ("eval/nceval/nndata/generate.py", "*"): SOURCE,
    ("eval/nceval/nndata/__main__.py", "*"): SOURCE,
    ("eval/nceval/metrics.py", "*"): FILTER,
    ("eval/nceval/svcbase.py", "ScaledFrames"): FILTER,
    ("eval/nceval/conformance.py", "*"): CONFORMANCE,
    ("eval/nceval/config.py", "<module>"): NAME,
    ("eval/nceval/fingerprint.py", "*"): CONFORMANCE,
    ("tools/dev/aws_decode_speed.py", "*"): TOOLING,
    ("tools/dev/decoder_speed.py", "*"): TOOLING,
    ("tools/dev/decoder_yardstick.py", "*"): TOOLING,
    ("tools/dev/rc_stress.py", "source_command"): SOURCE,
    ("tools/dev/conformance_manifest.py", "*"): CONFORMANCE,
    ("tools/dev/vvc_foreign_corpus.py", "*"): CONFORMANCE,
    ("tools/dev/vvc_conformance_fetch.py", "*"): CONFORMANCE,
    ("tools/dev/verify_arm.py", "*"): CONFORMANCE,
    ("tools/dev/open_subset.py", "*"): CONFORMANCE,
    ("tools/dev/content_stats.py", "*"): SOURCE,
    ("tools/dev/measure_image.py", "*"): SOURCE,
    ("tools/dev/nc_remote_data.py", "*"): NAME,
    ("tools/dev/rc_stability.py", "*"): SOURCE,
    ("tools/dev/hevc_block_compare.py", "*"): TOOLING,
    ("tools/dev/frame_cost.py", "*"): PROBE,
    ("tools/dev/structure_arms.py", "*"): PROBE,
}


def docstring_nodes(tree: ast.AST) -> set[int]:
    """ids of the string constants that are docstrings or bare expression strings."""
    return {id(node.value) for node in ast.walk(tree)
            if isinstance(node, ast.Expr) and isinstance(node.value, ast.Constant)}


def hits(path: Path) -> list[tuple[str, int, str]]:
    """(enclosing top-level function or class, line, literal) of each ffmpeg/ffprobe string."""
    tree = ast.parse(path.read_text(), str(path))
    skip = docstring_nodes(tree)
    found = []
    for top in tree.body:
        owner = top.name if isinstance(top, (ast.FunctionDef, ast.AsyncFunctionDef,
                                             ast.ClassDef)) else "<module>"
        for node in ast.walk(top):
            if (isinstance(node, ast.Constant) and isinstance(node.value, str)
                    and id(node) not in skip and FFMPEG.search(node.value)):
                found.append((owner, node.lineno, node.value[:60]))
    return found


def problems(repo: Path = REPO) -> list[str]:
    out = []
    for root in ROOTS:
        for path in sorted((repo / root).rglob("*.py")):
            module = path.relative_to(repo).as_posix()
            for owner, line, text in hits(path):
                if (module, owner) not in ALLOWED and (module, "*") not in ALLOWED:
                    out.append(f"{module}:{line} ({owner}): {text!r}: a scoring decode must go "
                               f"through tools/bench/score.py `decode`, never ffmpeg; if this "
                               f"is not a scored decode, add it to ALLOWED with its reason")
    return out


def main() -> int:
    found = problems()
    for line in found:
        print(line)
    if found:
        print(f"check_scoring_decoders: {len(found)} ffmpeg/ffprobe use(s) outside the allowlist")
        return 1
    print("check_scoring_decoders: no scoring decode by ffmpeg")
    return 0


if __name__ == "__main__":
    sys.exit(main())
