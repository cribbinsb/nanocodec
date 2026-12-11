"""One scoring path (owner, 2026-12-09: "why do we need an 'older path', more duplication,
confusion, and places to go wrong"): quality is scored from a decode of the stream by one
scorer, `tools/bench/score.py`; the encoder's reconstruction is for conformance identity only.

Two guards:
  - no timed or instruction-counted encode carries `--display-recon` or `--sse-log` (writing
    the reconstruction or its squared errors is work the benchmark's encodes do not do);
  - no second module computes metrics: the metric tools of `nceval.metrics` are called only by
    `tools/bench/score.py` (the older reconstruction-scoring modules were removed on
    2026-12-09; nceval.scorer is how nceval's tools reach score.py).
"""
import ast
import re
from pathlib import Path

import pytest

from nceval import fairness

ROOT = Path(__file__).resolve().parents[2]
RECON_FLAGS = ("--display-recon", "--sse-log")

#: Where timed and instruction-counted encodes are built and run: the benchmark's boxes and
#: planner, the dev screens (paid and local, fast loop and long window), the pool A/B and the
#: CPU A/B tools.
TIMED_ENCODE_SOURCES = (
    "tools/bench/box.py", "tools/bench/plan.py", "tools/bench/fleet.py",
    "tools/bench/devscreen.py", "tools/bench/localscreen.py", "tools/bench/longwindow.py",
    "tools/bench/halfload.py", "tools/bench/wholebox.py", "tools/bench/curvecheck.py",
    "tools/bench/fastfront.py", "tools/dev/pool_ab.py", "tools/dev/aws_cpu_ab.py",
    "tools/dev/cpu_ab_box.py", "tools/dev/cpu_ab_shard.py", "eval/nceval/ctc/worker.py",
    "eval/nceval/encoders/nanocodec.py",
)

#: The one module that computes metrics from a stream (decode, then `nceval.metrics`).
SCORER = "tools/bench/score.py"
#: The metric library itself.
METRIC_LIBRARY = "eval/nceval/metrics.py"
#: The metric tools: what turns frames into quality numbers.
METRIC_TOOLS = frozenset({
    "MetricSession", "score_files", "real_metrics", "profile_metrics", "vmaf_v1_and_ms_ssim",
    "PsnrMetric", "EncoderPsnrMetric", "MsSsimMetric", "VmafxMetric", "VmafV1Metric",
    "VmafV1DisplayMetric", "NativeVmafMetric", "XpsnrMetric", "legacy_vmaf_metric",
    "vmafx_command", "all_metrics", "psnr", "xpsnr", "vmaf", "vmaf_v1", "ms_ssim",
})


def test_our_benchmark_commands_never_write_the_reconstruction():
    for family, _ in fairness.families().items():
        if not family.startswith("nanocodec"):
            continue
        for mode in ("cbr", "qp"):
            values = {"BIN": "B", "INPUT": "I", "OUTPUT": "O", "W": 1280, "H": 720,
                      "FPS_NUM": 30, "FPS_DEN": 1, "N": 150, "KEYINT": 300,
                      ("KBPS" if mode == "cbr" else "QP"): 100}
            argv = fairness.command(family, mode, values)
            assert not set(RECON_FLAGS) & set(argv), (family, mode)


#: Every reconstruction an encoder can be asked for: ours (--recon, --display-recon), the SSE
#: log, and the reference adapters' (x264 --dump-yuv, kvazaar --debug).
ANY_RECON = (*RECON_FLAGS, "--recon", "--dump-yuv", "--debug")


def test_the_standards_lens_times_plain_encodes_and_checks_recon_untimed(fake_paths):
    """The lens's generated commands (nceval.ctc.plan, through the encoder adapters): the
    timed encode of every encoder, fixed QP and CBR, writes no reconstruction; our CBR writes
    its coded frames' times (to place held frames on the decoded timeline); only the
    untimed conformance re-run asks for --recon (2026-12-09 review: the guard missed flags
    the adapter supplied)."""
    from nceval.ctc import conditions, plan
    jobs = plan.plan(list(conditions.CONDITIONS), fake_paths)
    own = [j for j in jobs if j["own"]]
    assert {j["kind"] for j in own} == {"qp", "cbr"}
    for job in jobs:
        assert not set(ANY_RECON) & set(job["encode"]), job["id"]
    for job in own:
        assert ("--timestamps-out" in job["encode"]) == (job["kind"] == "cbr"), job["id"]
        assert job["conformance"][-2:] == ["--recon", "{RECON}"], job["id"]
        assert "{CHECK}" in job["conformance"], job["id"]


@pytest.mark.parametrize("source", TIMED_ENCODE_SOURCES)
def test_no_timed_or_counted_encode_names_a_reconstruction_flag(source):
    text = (ROOT / source).read_text()
    assert not [flag for flag in RECON_FLAGS if flag in text], source


def metric_tool_uses(path: Path) -> set[str]:
    """The metric tools `path` imports from `nceval.metrics` or calls through that module
    (under any name it imports it as)."""
    tree = ast.parse(path.read_text())
    used, aliases = set(), set()
    for node in ast.walk(tree):
        if isinstance(node, ast.ImportFrom):
            if (node.module or "").split(".")[-1] == "metrics":
                used |= {alias.name for alias in node.names} & METRIC_TOOLS
            elif (node.module or "nceval").split(".")[-1] == "nceval" or node.level:
                aliases |= {a.asname or a.name for a in node.names if a.name == "metrics"}
        elif isinstance(node, ast.Import):
            aliases |= {a.asname for a in node.names if a.name == "nceval.metrics" and a.asname}
    for node in ast.walk(tree):
        if isinstance(node, ast.Attribute) and node.attr in METRIC_TOOLS and \
                isinstance(node.value, ast.Name) and node.value.id in aliases:
            used.add(node.attr)
    return used


def python_sources() -> list[Path]:
    return [p for top in ("eval", "tools") for p in (ROOT / top).rglob("*.py")
            if "tests" not in p.relative_to(ROOT).parts and "__pycache__" not in p.parts]


#: A metric tool's own arguments (libvmaf/VMAFx features and modes, an ffmpeg metric filter):
#: a module holding one invokes a metric tool itself.
METRIC_ARGUMENT = re.compile(
    r"^--(aom_ctc|feature|no_prediction|frame_cnt)$"
    r"|^(float_ms_ssim|psnr|xpsnr|float_ssim|ciede|psnr_hvs|cambi)="
    r"|\](psnr|ssim|xpsnr|libvmaf)\b")
#: The same in a shell command line.
SHELL_METRIC = re.compile(r"--aom_ctc|--feature +(psnr|float_ms_ssim|xpsnr)"
                          r"|lavfi.*(psnr|ssim|libvmaf)")


def metric_arguments(path: Path) -> set[str]:
    """String constants of `path` that are a metric tool's arguments."""
    return {node.value for node in ast.walk(ast.parse(path.read_text()))
            if isinstance(node, ast.Constant) and isinstance(node.value, str)
            and METRIC_ARGUMENT.search(node.value)}


def test_only_the_scorer_invokes_a_metric_tool():
    """2026-12-09 re-review: the standards lens's worker ran libvmaf and XPSNR itself, which
    the import check below cannot see. Only the scorer and the metric library it drives may
    hold a metric tool's arguments, in Python or in a tools/ shell script."""
    python = {str(p.relative_to(ROOT)) for p in python_sources() if metric_arguments(p)}
    assert python - {SCORER, METRIC_LIBRARY} == set(), \
        "a metric tool invoked outside tools/bench/score.py: score through it"
    shell = [str(p.relative_to(ROOT)) for p in (ROOT / "tools").rglob("*.sh")
             if SHELL_METRIC.search(p.read_text(errors="replace"))]
    assert shell == []


def test_one_module_computes_metrics_from_a_stream():
    users = {str(p.relative_to(ROOT)) for p in python_sources() if metric_tool_uses(p)}
    assert SCORER in users
    assert users - {SCORER, METRIC_LIBRARY} == set(), \
        "a second metric-scoring implementation: score through tools/bench/score.py"


#: A tool or module pointer: `python3 -m nceval.NAME`, or a script under tools/.
TOOL_POINTER = re.compile(r"-m nceval\.(\w+)|\btools/(?:dev|bench|ci|web|anchors|release)/[a-z_][\w./-]*\.(?:py|sh)")
#: Words that mark a pointer as history (it names what was removed), in its paragraph.
HISTORY = re.compile(r"removed|retired|record only|before 2026-12-09", re.I)


def paragraph(lines: list[str], n: int) -> str:
    """Line `n` with its neighbours up to the nearest blank lines."""
    start, end = n, n
    while start > 0 and lines[start - 1].strip():
        start -= 1
    while end + 1 < len(lines) and lines[end + 1].strip():
        end += 1
    return " ".join(lines[start:end + 1])


def missing_pointers(path: Path) -> list[str]:
    modules = {p.stem for p in (ROOT / "eval" / "nceval").iterdir()}
    lines = path.read_text(errors="replace").splitlines()
    missing = []
    for n, line in enumerate(lines):
        if HISTORY.search(paragraph(lines, n)):
            continue
        for match in TOOL_POINTER.finditer(line):
            gone = match.group(1) not in modules if match.group(1) else \
                not (ROOT / match.group(0)).exists()
            if gone:
                missing.append(f"{path.relative_to(ROOT)}:{n + 1}: {match.group(0)}")
    return missing


def test_no_runnable_tool_or_procedure_points_at_a_removed_tool():
    """2026-12-09 review: a kept wrapper still ran the removed nceval.clipselect, and
    aws_choose printed an aws_measure command. Every script, module and the procedures
    name only tools that exist (history passages say "removed" or "retired")."""
    sources = [*python_sources(), *(ROOT / "tools").rglob("*.sh"), ROOT / "docs" / "PROCEDURES.md",
               ROOT / "eval" / "README.md"]
    assert [m for path in sources for m in missing_pointers(path)] == []
