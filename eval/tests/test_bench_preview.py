"""tools/bench/preview.py: a benchmark report as the BP-3 pages' data, figures unchanged."""
import json
import sys
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "bench"))
import preview as bench_site  # noqa: E402

SERIES = "c8i"
BINARIES = {"nanocodec": "aa", "x264": "bb", "x265": "cc"}
COMMIT = "0123456789abcdef0123456789abcdef01234567"


def build_store(path, own_sha="aa"):
    """A build record: ours at COMMIT, x264 with the run's hash, x265 with another."""
    path.mkdir()
    (path / "BUILD.json").write_text(json.dumps({"nanocodec": {
        "commit": COMMIT, "version": f"nanocodec 9.9.9 {COMMIT}", "sha256": own_sha, "build": "PGO"}}))
    (path / "SHA256SUMS").write_text("bb  bin/x264\nzz  bin/x265\n")
    tool = {"ref": "v1", "commit": COMMIT, "lto": "yes", "pgo": "yes"}
    (path / "build-flags.json").write_text(json.dumps({"tools": {"x264": tool, "x265": tool}}))
    return path


def bd(mean):
    return {m: {"mean": mean, "low": mean - 1, "high": mean + 1} for m in bench_site.METRICS}


def row(mean, own_mean=None, drop=False, clips=3):
    return {"clips": clips, "own_clips": clips + 1, "missing": {"c": "3 points"},
            "headline_set": "own clips (+drop row)" if drop else "common set",
            "bd": bd(mean), "bd_own_set": bd(mean if own_mean is None else own_mean),
            "speed_mpix_per_cpu_s": 50.0, "speed_raw_mpix_per_cpu_s": 51.0, "speed_clips": clips,
            "compliance": None,
            "exclusion_check": {"missing_clips": 1, "ours_bd_j_on_missing": float("nan")}}


def write_report(bench, dataset, mode, families, view_clips=10, common_clips=8):
    path = bench_site.report_path(bench, dataset, mode, SERIES)
    path.parent.mkdir(parents=True)
    zero = {"j": "x264-medium", "vmaf_v1": "x264-medium", "psnr_yuv": "x264-medium~psnr",
            "ms_ssim": "x264-medium~ssim"}
    path.write_text(json.dumps({
        "manifests": [{"procedure_commit": "abc", "phase": {"INIT_MS": 1000},
                       "phase_name": "interim", "binaries": BINARIES}],
        "series": {SERIES: {"view_clips": view_clips, "common_clips": common_clips,
                            "families": families, "zero_line": zero, "front": ["x264-medium"]}},
        "speed_provisional": False, "envelope": True, "envelope_dropped": {},
        "v6_failures": [], "refused_boxes": {}, "quality_series": "c8a",
        "timing_series": SERIES}))


FAMILIES = {"x264-medium": row(0.0), "x264-medium~psnr": row(-5.0), "nanocodec-av1@fast": row(-30.0, -28.0),
            "libvpx-vp9-cpu7+drop": row(4.0, drop=True), "openh264-baseline": row(20.0),
            "openh264-baseline~aq": row(20.0)}


def test_a_report_becomes_a_view_with_its_own_figures(tmp_path):
    write_report(tmp_path, "ours", "cbr", FAMILIES)
    data = bench_site.site_data(tmp_path, SERIES)
    (view,) = data["views"]
    ours = view["values"]["nanocodec-av1@fast"]
    assert ours["common"]["j"] == {"mean": -30.0, "low": -31.0, "high": -29.0}
    assert ours["own"]["j"]["mean"] == -28.0 and (ours["clips"], ours["own_clips"], ours["lost"]) == (3, 4, 1)
    assert ours["exclusion_check"]["ours_bd_j_on_missing"] is None  # NaN is not JSON
    assert view["primary_set"] == bench_site.SET_COMMON and data["procedure"] == bench_site.UNRECORDED_PROCEDURE
    json.dumps(data, allow_nan=False)


def test_missing_reports_are_listed_not_invented(tmp_path):
    write_report(tmp_path, "ours", "cbr", FAMILIES)
    data = bench_site.site_data(tmp_path, SERIES)
    assert {m["id"] for m in data["missing"]} == {"ours-qp", "vc1k-cbr", "vc1k-qp", "aomctc-cbr", "aomctc-qp"}


def test_a_thin_common_set_opens_on_each_familys_own_clips(tmp_path):
    write_report(tmp_path, "aomctc", "cbr", FAMILIES, view_clips=34, common_clips=9)
    (view,) = bench_site.site_data(tmp_path, SERIES)["views"]
    assert view["primary_set"] == bench_site.SET_OWN


def test_identically_measured_twins_are_shown_once(tmp_path):
    write_report(tmp_path, "ours", "cbr", FAMILIES)
    (view,) = bench_site.site_data(tmp_path, SERIES)["views"]
    assert view["same_streams"] == {"openh264-baseline~aq": "openh264-baseline"}
    assert "openh264-baseline~aq" not in view["values"] and "x264-medium~psnr" in view["values"]


@pytest.mark.parametrize("family, owner, codec, tuned, drop", [
    ("nanocodec-vvc@veryslow", "nanocodec", "vvc", False, False),
    ("x265-fast~ssim", "x265", "hevc", True, False),
    ("openh264-baseline~cabac", "openh264", "h264", False, False),
    ("libaom-av1-cpu10+drop", "libaom", "av1", False, True),
    ("svtav1-m12", "SVT-AV1", "av1", False, False),
])
def test_families_are_described(family, owner, codec, tuned, drop):
    p = bench_site.describe(family)
    assert (p["owner"], p["codec"], p["metric_tuned"], p["drop"]) == (owner, codec, tuned, drop)


def test_the_preview_directory_is_self_contained(tmp_path):
    write_report(tmp_path / "bench", "ours", "cbr", FAMILIES)
    index = bench_site.write_site(bench_site.site_data(tmp_path / "bench", SERIES), tmp_path / "out")
    assert index.is_file() and (index.parent / "data" / bench_site.DATA_NAME).is_file()
    assert all((index.parent / name).is_file() for name in bench_site.SHARED_ASSETS)


def test_the_build_is_the_record_whose_hashes_equal_the_runs(tmp_path):
    build = bench_site.build_identity([{"binaries": BINARIES}], build_store(tmp_path / "store"))
    assert build["nanocodec"]["commit"] == COMMIT[:bench_site.COMMIT_SHOWN]
    assert build["nanocodec"]["version"] == "nanocodec 9.9.9" and build["nanocodec"]["build"] == "PGO"
    versions = {r["name"]: r["version"] for r in build["references"]}
    assert versions["x264"] == "v1"
    assert versions["x265"] is None  # another binary than the record's
    assert versions["libvpx"] is None  # not in the run or the record


def test_a_build_the_record_does_not_hold_is_not_recorded(tmp_path):
    other = bench_site.build_identity([{"binaries": BINARIES}], build_store(tmp_path / "store", "ff"))
    none = bench_site.build_identity([{"binaries": BINARIES}], tmp_path / "absent")
    assert other["nanocodec"] is None and none["nanocodec"] is None
    assert all(r["version"] is None for r in none["references"])


def history_report(tmp_path, day, mode, families):
    write_report(tmp_path / "scratch" / day / mode, "ours", mode, families)
    target = tmp_path / "history" / "reports" / day / mode
    target.mkdir(parents=True)
    source = bench_site.report_path(tmp_path / "scratch" / day / mode, "ours", mode, SERIES)
    (target / "report.json").write_text(source.read_text())


def test_history_frames_are_the_finished_days(tmp_path):
    history = tmp_path / "history"
    history.mkdir()
    days = [{"day": d, "commit": COMMIT, "full": COMMIT, "codecs": "av1"}
            for d in ("2026-11-06", "2026-11-09", "2026-11-10")]
    (history / "days.json").write_text(json.dumps(days))
    history_report(tmp_path, "2026-11-06", "qp", FAMILIES)
    history_report(tmp_path, "2026-11-09", "cbr", FAMILIES)
    history_report(tmp_path, "2026-11-06", "cbr", {"x264-medium": row(0.0)})  # zero line only
    (history / "reports" / "2026-11-06" / "conditions.json").write_text(json.dumps({"cbr": False}))
    data = bench_site.preview_history.history_data(
        history, tmp_path / "no-captions.json", {}, bench_site.describe, bench_site.finite)
    assert [f["id"] for f in data["frames"]] == ["2026-11-06", "2026-11-09"]  # 11-10: no report
    first, second = data["frames"]
    assert first["views"]["cbr"] is None and first["views"]["qp"]["values"]["av1@fast"]["j"] == -30.0
    assert data["absent"]["2026-11-06/cbr"] == bench_site.preview_history.NO_CBR
    assert data["absent"]["2026-11-10/qp"] == bench_site.preview_history.UNFINISHED
    assert second["rungs"] == {"av1": ["fast"]}
    assert data["references"] == {"cbr": None, "qp": None}
    history_report(tmp_path, "references", "cbr", FAMILIES)
    data = bench_site.preview_history.history_data(
        history, tmp_path / "no-captions.json", {}, bench_site.describe, bench_site.finite)
    refs = data["references"]["cbr"]["values"]
    assert set(refs) == {"x264-medium", "openh264-baseline", "openh264-baseline~aq"}
    assert refs["x264-medium"]["clips"] == 4  # its own anchor-valid clips, not the common set
    json.dumps(data, allow_nan=False)


def test_a_days_compliance_is_the_worst_of_our_families():
    rows = {"nanocodec-av1@fast": {"compliance": {"own_rate": {"worst_peak_buffers": 1.04}, "mean_rate_over_target": 0.99}},
            "nanocodec-av1@slow": {"compliance": {"own_rate": {"worst_peak_buffers": 1.0}, "mean_rate_over_target": 1.05}},
            "x264-medium": {"compliance": {"own_rate": {"worst_peak_buffers": 2.0}}}}
    figures = {r["label"]: r["value"] for r in bench_site.preview_history.compliance(rows)}
    assert figures["worst buffer peak at its own rate"] == "1.040 buffers"
    assert figures["achieved / target rate, highest family mean"] == "1.050"
