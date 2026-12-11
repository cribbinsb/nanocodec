"""The standards lens (nceval.ctc): sealing, job plans, the worker's parsers, the BD tables."""

from __future__ import annotations

import argparse
import json
import stat
import subprocess
import sys
from pathlib import Path

import pytest

from nceval import levers, pool
from nceval.ctc import conditions, local, plan, report, sequences, worker
from nceval.scorer import shared_scorer

#: The shared scorer (tools/bench/score.py): the lens's metric profiles live there.
LENS = shared_scorer()

def test_every_sequence_family_is_sealed_from_the_pool():
    assert sequences.KRISTEN_AND_SARA_FAMILY in pool.SEALED_FAMILIES
    assert {s.family for s in sequences.ALL} <= pool.SEALED_FAMILIES


def test_sequences_are_8bit_and_licensed():
    for s in sequences.ALL:
        assert "10bit" not in s.name and s.licence.notice_url.startswith("https://")
    assert all(s.md5 and len(s.md5) == 32 for s in sequences.AOM_LD)


def test_plan_names_only_run_directory_tools_and_placeholders(fake_paths):
    jobs = plan.plan(list(conditions.CONDITIONS), fake_paths)
    assert jobs and all(j["encode"][0].startswith("bin/") for j in jobs)
    own = [j for j in jobs if j["own"]]
    assert all(len(j["decoders"]) == 2 for j in own)
    cbr = [j for j in jobs if j["kind"] == "cbr"]
    ids = {j["id"] for j in jobs}
    assert cbr and all("{KBPS}" in j["encode"] and j["rate_of"] in ids for j in cbr)
    assert not any(str(fake_paths.anchors) in a for j in jobs for a in j["encode"])


def test_slow_reference_encoders_run_on_small_classes_only(fake_paths):
    jobs = plan.plan(["aom-ld"], fake_paths, encoders=["vtm-ldp", "aom-good-s0-ld"])
    classes = {(j["encoder"], sequences.by_name(j["sequence"]).sequence_class) for j in jobs}
    assert classes == {("vtm-ldp", "A5"), ("aom-good-s0-ld", "A4"), ("aom-good-s0-ld", "A5")}
    assert not plan.plan(["jvet-e"], fake_paths, encoders=["vtm-ldp"])


def test_each_scale_has_six_points_and_the_jvet_four():
    assert all(len(points) == 6 for points in conditions.POINTS.values())
    assert conditions.JVET_CTC_QPS == (22, 27, 32, 37)


def test_ivf_payload_excludes_file_and_frame_headers(tmp_path):
    stream = tmp_path / "s.ivf"
    frames = [b"a" * 10, b"b" * 25]
    stream.write_bytes(b"\0" * worker.IVF_FILE_HEADER + b"".join(
        len(f).to_bytes(4, "little") + b"\0" * 8 + f for f in frames))
    assert worker.payload_bytes(stream, "ivf") == (35, 2)
    assert worker.payload_bytes(stream, "annexb") == (stream.stat().st_size, 0)


def test_shards_partition_the_jobs_and_keep_cbr_twins_together(fake_paths):
    jobs = plan.plan(["aom-ld"], fake_paths)
    shards = [plan.shard(jobs, i, 3) for i in (1, 2, 3)]
    assert sorted(j["id"] for s in shards for j in s) == sorted(j["id"] for j in jobs)
    for part in shards:
        ids = {j["id"] for j in part}
        assert all(j["rate_of"] in ids for j in part if j["kind"] == "cbr")


def test_y4m_frames_become_raw_i420(tmp_path):
    frame_bytes = 4 * 2 * 3 // 2
    y4m = tmp_path / "s.y4m"
    y4m.write_bytes(b"YUV4MPEG2 W4 H2 F30:1 C420jpeg\n" + b"".join(
        b"FRAME\n" + bytes([i]) * frame_bytes for i in range(3)))
    raw = tmp_path / "s.yuv"
    assert worker.y4m_to_raw(y4m, raw, 2, frame_bytes) == 2
    assert raw.read_bytes() == bytes([0]) * frame_bytes + bytes([1]) * frame_bytes


def _record(job_id: str, kbps: float, psnr: float) -> dict:
    means = {m: psnr for m in LENS.LENS_MEAN_METRICS}
    return {"id": job_id, "kbps": kbps, "user_s": 1.0, "means": means, "scoring": worker.SCORING,
            "overall_psnr": {"apsnr_y": psnr, "apsnr_cb": psnr, "apsnr_cr": psnr},
            "per_frame": {m: [psnr] * 2 for m in LENS.LENS_PER_FRAME}}


def test_report_halving_the_rate_at_equal_quality_is_minus_fifty(tmp_path):
    seq = "FourPeople_480x270_60"
    for i, q in enumerate((22, 27, 32, 37)):
        psnr = 40.0 - 3 * i
        for encoder, kbps in (("hm-ldp", 800 / 2 ** i), ("x264-medium", 400 / 2 ** i)):
            path = tmp_path / "aom-ld" / seq / encoder / f"q{q}.json"
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(json.dumps(_record(f"aom-ld/{seq}/{encoder}/q{q}", kbps, psnr)))
    summary = report.report([tmp_path], tmp_path / "out")
    rows = {(r["anchor"], r["test"], r["metric"]): r for r in summary["rows"]}
    assert rows[("hm-ldp", "x264-medium", "Y")]["bd"] == pytest.approx(-50.0)
    assert rows[("hm-ldp", "x264-medium", "Weighted")]["bd"] == pytest.approx(-50.0)
    assert (tmp_path / "out" / "bd.csv").exists()


def _local_args(**overrides) -> argparse.Namespace:
    values = {"conditions": "aom-ld", "sequences": "FourPeople_480x270_60", "kinds": "qp,cbr",
              "encoder": "nanocodec-av1", "param": ["refs.second=1"], "label": "two",
              "x264": "qp"}
    return argparse.Namespace(**{**values, **overrides})


def test_local_variant_is_renamed_decoded_once_and_carries_its_params(fake_paths, monkeypatch):
    monkeypatch.setattr(local, "load_paths", lambda: fake_paths)
    jobs = local.local_jobs(_local_args(), Path("/src"))
    assert len(jobs) == 12 and all(j["encoder"] == "nanocodec-av1+two" for j in jobs)
    assert all(len(j["decoders"]) == 1 and "conformance" not in j
               and j["encode"][-2:] == ["--param", "refs.second=1"] for j in jobs)
    assert all(j["bitstream"] in j["encode"] and "+two" in j["bitstream"] for j in jobs)
    ids = {j["id"] for j in jobs}
    assert all(j["rate_of"] in ids for j in jobs if j["kind"] == "cbr")


def test_local_x264_cbr_twin_uses_the_charts_vbv(fake_paths, monkeypatch):
    monkeypatch.setattr(local, "load_paths", lambda: fake_paths)
    jobs = local.local_jobs(_local_args(encoder="x264-medium", x264="psnr-cbr"), Path("/src"))
    cbr = [j for j in jobs if j["kind"] == "cbr"]
    assert len(cbr) == 6 and len(jobs) == 12
    for job in cbr:
        encode = job["encode"]
        assert "--qp" not in encode and encode.count("{KBPS}") == 3
        assert encode[encode.index("--tune") + 1] == "zerolatency,psnr"
        assert job["bitstream"] in encode and job["rate_of"] in {j["id"] for j in jobs}


def test_lean_points_have_the_weighted_and_j_figures(tmp_path):
    record = _record("aom-ld/FourPeople_480x270_60/x/q22", 100.0, 40.0)
    record["means"] = {k: record["means"][k] for k in ("psnr_y", "psnr_cb", "psnr_cr",
                                                       "float_ms_ssim", "vmaf_v1")}
    quality = report.quality_of(record)
    assert {"Y", "U", "V", "PSNR-YUV", "MS-SSIM", "VMAF-v1"} <= set(quality)
    assert "VMAF" not in quality


def test_local_run_that_expands_to_no_jobs_names_the_encoder(fake_paths, monkeypatch):
    monkeypatch.setattr(local, "load_paths", lambda: fake_paths)
    with pytest.raises(SystemExit, match="nanocodec-av1@nosuchrung"):
        local.local_jobs(_local_args(encoder="nanocodec-av1@nosuchrung"), Path("/src"))


def test_every_lens_rung_of_ours_has_jobs(fake_paths, monkeypatch):
    monkeypatch.setattr(local, "load_paths", lambda: fake_paths)
    for rung in ("", "@fast", "@slower"):
        assert local.local_jobs(_local_args(encoder=f"nanocodec-av1{rung}"), Path("/src"))


def test_compare_records_a_variant_against_its_base_in_the_lever_ledger(tmp_path, monkeypatch):
    """A variant at half its base's rate, equal quality: about -50 BD points in Weighted
    and J against x264 medium beside its base, recorded with its overrides."""
    seq = "FourPeople_480x270_60"
    results = tmp_path / "results"
    for i, q in enumerate((110, 135, 160, 185)):
        psnr = 40.0 - 3 * i
        for encoder, kbps in (("x264-medium", 400 / 2 ** i),
                              ("nanocodec-av1@faster", 400 / 2 ** i),
                              ("nanocodec-av1@faster+half", 200 / 2 ** i)):
            path = results / "aom-ld" / seq / encoder / f"q{q}.json"
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(json.dumps(_record(f"aom-ld/{seq}/{encoder}/q{q}", kbps, psnr)))
    (results / local.VARIANTS_FILE).write_text(json.dumps(
        {"variant": "nanocodec-av1@faster+half", "encoder": "nanocodec-av1@faster",
         "params": ["av1.cdef_local_search_period=8"], "commit": "abc"}) + "\n")
    stored = tmp_path / "points.csv"
    stored.write_text("condition,sequence,encoder,kind,q,kbps,user_s\n")
    spool = tmp_path / "spool.jsonl"
    monkeypatch.setenv("NC_LEVERS_SPOOL", str(spool))
    local.compare(argparse.Namespace(
        results=str(results), points=str(stored), anchor="x264-medium",
        paired_with=None, stored_tests=None, json=None, ledger="nanocodec-av1@faster"))
    # the lens row has no CPU, so it is kept apart from the ledger (levers.record)
    [row] = levers.read_rows(levers.unpriced_path())
    assert row["level"] == "lens" and row["base"] == "faster" and row["commit"] == "abc"
    assert row["overrides"] == {"av1.cdef_local_search_period": 8.0} and row["n"] == 1
    assert row["weighted"] == pytest.approx(-50.0, abs=0.1)


def test_xpsnr_points_report_xpsnr_beside_j(tmp_path):
    seq = "FourPeople_480x270_60"
    for i, q in enumerate((22, 27, 32, 37)):
        psnr = 40.0 - 3 * i
        for encoder, kbps in (("hm-ldp", 800 / 2 ** i), ("x264-medium", 400 / 2 ** i)):
            record = _record(f"aom-ld/{seq}/{encoder}/q{q}", kbps, psnr)
            record["xpsnr_per_frame"] = {"xpsnr_y": [psnr - 1] * 2, "xpsnr_cb": [psnr] * 2,
                                         "xpsnr_cr": [psnr] * 2}
            path = tmp_path / "aom-ld" / seq / encoder / f"q{q}.json"
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(json.dumps(record))
    points = report.load_points([tmp_path])
    assert points[0].quality["XPSNR-YUV"] == pytest.approx((6 * 39.0 + 40.0 + 40.0) / 8)
    rows = {(r["anchor"], r["test"], r["metric"]): r
            for r in report.report([tmp_path], tmp_path / "out")["rows"]}
    assert rows[("hm-ldp", "x264-medium", "XPSNR-YUV")]["bd"] == pytest.approx(-50.0)
    a, t = (report.Curves(points).get("aom-ld", seq, e) for e in ("hm-ldp", "x264-medium"))
    figures = local.figures(a, t)
    assert figures["XPSNR-YUV"] == pytest.approx(-50.0) and "XPSNR-YUV" not in local.J_METRICS


def test_staging_with_the_xpsnr_scorer_keeps_its_library_layout(tmp_path, fake_paths):
    build = tmp_path / "vmafx-build"
    (build / "tools").mkdir(parents=True)
    (build / "src").mkdir()
    (build / "tools" / "vmaf").write_text("tool")
    for name in plan.XPSNR_LIBRARIES:
        (build / "src" / name).write_text(name)
    tools = {p.name: p for p in (fake_paths.anchors / "bin").iterdir()} | {"vmaf": build / "tools" / "vmaf"}
    jobs = [{"id": "a", "encode": ["bin/x264"], "decoders": [["bin/ffmpeg-decode"]],
             "sequence": "FourPeople_480x270_60", "frames": 2, "source": "/mnt/ctc/x.yuv"}]
    run = tmp_path / "run"
    plan.stage(run, jobs, tools, [], build / "tools" / "vmaf")
    assert (run / worker.XPSNR_SCORER).read_text() == "tool"
    assert all((run / "vmafx" / "src" / name).read_text() == name for name in plan.XPSNR_LIBRARIES)
    assert json.loads((run / "jobs.json").read_text())[0]["xpsnr"] is True


def test_anchor_tools_take_the_timed_reference_build(tmp_path):
    """A lens reference codes with the program its timing runs (config.REFERENCE_BUILDS);
    a program only the anchors prefix has stays from there."""
    from nceval.config import QUALITY_MACHINE, REFERENCE_BUILDS, Paths
    from nceval.ctc.plan import anchor_tools
    anchors, timed = tmp_path / "anchors", tmp_path / REFERENCE_BUILDS[QUALITY_MACHINE] / "bin"
    (anchors / "bin").mkdir(parents=True)
    timed.mkdir(parents=True)
    for directory, name in ((anchors / "bin", "x264"), (anchors / "bin", "ldecod"),
                            (timed, "x264")):
        (directory / name).write_text("")
    tools = anchor_tools(Paths(data_root=tmp_path, anchors=anchors, nanocodec_bin=tmp_path))
    assert tools["x264"] == timed / "x264"
    assert tools["ldecod"] == anchors / "bin" / "ldecod"


# --- the worker scores decoded pictures for every encoder (owner, 2026-12-09) ---------------

#: A 4x4 I420 frame of the worker tests.
TINY = 4 * 4 * 3 // 2

FAKE_ENCODER = """#!/usr/bin/env python3
# Codes input frames 0, 1 and 3 of 4 (frame 2 held), one byte per coded picture.
import sys
args = sys.argv[1:]
open("encodes.log", "a").write(" ".join(args) + "\\n")
value = dict(zip(args, args[1:]))
coded = bytes([10, 20, 40])
open(value["--output"], "wb").write(coded)
if "--timestamps-out" in value:
    open(value["--timestamps-out"], "w").write("# timestamp format v2\\n0\\n33.333\\n100\\n")
if "--recon" in value:
    with open(value["--recon"], "wb") as out:
        for v in coded:
            out.write(bytes([v]) * %d)
""" % TINY

FAKE_DECODER = """#!/usr/bin/env python3
import sys
stream, out = sys.argv[1:3]
with open(out, "wb") as pipe:
    for v in open(stream, "rb").read():
        pipe.write(bytes([v]) * %d)
""" % TINY

FAKE_VMAF = """#!/usr/bin/env python3
# Reports each scored frame's first luma sample as psnr_y (the shown timeline), and logs
# its arguments (which profile the shared scorer asked for).
import json, sys
args = sys.argv[1:]
open("vmaf.log", "a").write(" ".join(args) + "\\n")
value = dict(zip(args, args[1:]))
data = sys.stdin.buffer.read()
frames = [data[i:i + %d] for i in range(0, len(data), %d)]
rows = [{"frameNum": i, "metrics": {"psnr_y": f[0], "psnr_cb": 0, "psnr_cr": 0}}
        for i, f in enumerate(frames)]
json.dump({"frames": rows, "pooled_metrics": {"psnr_y": {"mean": 0}},
           "aggregate_metrics": {}}, open(value["-o"], "w"))
""" % (TINY, TINY)


def tool(directory: Path, name: str, text: str) -> str:
    path = directory / name
    path.write_text(text)
    path.chmod(path.stat().st_mode | stat.S_IEXEC)
    return str(path)


@pytest.fixture
def worker_job(tmp_path, monkeypatch):
    """Our CBR job with a held frame, on fake encoder, decoders and scorer, in a run dir."""
    monkeypatch.chdir(tmp_path)
    monkeypatch.syspath_prepend(str(LENS.HERE))  # `import score`, as staged beside the worker
    (tmp_path / "bin").mkdir()
    tool(tmp_path / "bin", "vmaf", FAKE_VMAF)
    encoder = tool(tmp_path, "enc", FAKE_ENCODER)
    decoders = [[tool(tmp_path, name, FAKE_DECODER), "{BITSTREAM}", "{OUT}"]
                for name in ("dec-a", "dec-b")]
    (tmp_path / "src.yuv").write_bytes(bytes(TINY * 4))
    encode = [encoder, "--output", "streams/s.bin", "--timestamps-out", "{TIMES}"]
    return {"id": "c/s/nanocodec-av1/cbr1", "own": True, "kind": "cbr", "frames": 4,
            "width": 4, "height": 4, "frame_bytes": TINY, "fps": [30, 1],
            "source": str(tmp_path / "src.yuv"), "container": "annexb",
            "bitstream": "streams/s.bin", "decoders": decoders, "encode": encode,
            "conformance": plan.conformance_argv(encode)}


def test_worker_scores_the_decoded_pictures_with_held_frames_shown(worker_job, tmp_path):
    record = worker.run_job(worker_job, 100.0)
    assert record["per_frame"]["psnr_y"] == [10, 20, 20, 40]  # frame 2 held: frame 1 again
    assert record["held_frames"] == 1 and record["coded_frames"] == 3
    assert record["decoders_match"] == {"dec-a": True, "dec-b": True}
    timed, check = (tmp_path / "encodes.log").read_text().splitlines()
    assert "--recon" not in timed and "--display-recon" not in timed  # the timed encode
    assert "--recon" in check  # the untimed conformance re-run


def test_worker_refuses_a_fixed_qp_stream_that_holds_a_frame(worker_job):
    job = {**worker_job, "kind": "qp", "encode": worker_job["encode"][:3]}
    with pytest.raises(RuntimeError, match="decoded 3 frames of 4"):
        worker.run_job(job, None)


def test_worker_shown_timeline_from_coded_slots(tmp_path):
    times = tmp_path / "t.txt"
    times.write_text("# timestamp format v2\n0\n33.333\n100\n")
    assert worker.coded_slots(times, 30.0) == [0, 1, 3]
    out = []

    class Sink:
        def write(self, frame):
            out.append(frame)

    shown = worker.Shown(Sink(), [0, 1, 3], 5)
    for frame in (b"a", b"b", b"c"):
        shown.write(frame)
    assert out == [b"a", b"b", b"b", b"c", b"c"]
    with pytest.raises(RuntimeError):
        worker.Shown(Sink(), [1, 2], 4)


def staged_run(tmp_path: Path, job: dict, failing: bool = False) -> Path:
    """`job` staged by plan.stage (the worker, the shared scorer, bin/vmaf) in a fresh run
    directory, its encoder made to fail with `failing`."""
    run = tmp_path / "staged"
    encoder = Path(job["encode"][0])
    if failing:
        encoder.write_text("#!/bin/sh\nexit 1\n")
    plan.stage(run, [{**job, "sequence": "FourPeople_480x270_60"}],
               {"vmaf": tmp_path / "bin" / "vmaf"}, [local.WORKER])
    return run


def run_worker(run: Path) -> subprocess.CompletedProcess:
    return subprocess.run([sys.executable, "-I", "worker.py", "run", "--workers", "1"], cwd=run,
                          capture_output=True, text=True)


def test_a_staged_worker_scores_through_the_shared_scorer(worker_job, tmp_path):
    """A real staged run (plan.stage, `python3 -I worker.py run`) imports the score.py staged
    beside it and scores through its lens profile: the scorer's arguments reach libvmaf."""
    run = staged_run(tmp_path, {**worker_job, "kind": "qp", "encode": worker_job["encode"][:3],
                                "conformance": None, "frames": 3})
    assert (run / "score.py").resolve() == Path(LENS.__file__).resolve()
    done = run_worker(run)
    assert done.returncode == 0, done.stdout + done.stderr
    record = json.loads((run / "out" / "results" / f"{worker_job['id']}.json").read_text())
    assert record["scoring"] == worker.SCORING and record["per_frame"]["psnr_y"] == [10, 20, 40]
    assert "--aom_ctc v6.0" in (run / "vmaf.log").read_text()


def test_a_run_directory_of_the_older_protocol_is_refused(worker_job, tmp_path):
    run = staged_run(tmp_path, worker_job)
    old = run / "out" / "results" / f"{worker_job['id']}.json"
    old.parent.mkdir(parents=True)
    old.write_text(json.dumps({"id": worker_job["id"], "shown_equals_coded": True}))
    done = run_worker(run)
    assert done.returncode != 0 and "older protocol" in done.stderr


def test_a_failed_job_fails_the_run(worker_job, tmp_path):
    job = {**worker_job, "kind": "qp", "encode": worker_job["encode"][:3], "frames": 3}
    done = run_worker(staged_run(tmp_path, job, failing=True))
    assert done.returncode == 1 and "1 failed" in done.stdout


# --- every reader of lens results takes only the current protocol (worker.current_result) --

def legacy_record(job_id: str, kbps: float = 100.0) -> dict:
    """A result of the older protocol: no `scoring` mark (it scored our reconstruction)."""
    return {**_record(job_id, kbps, 40.0), "scoring": None, "shown_equals_coded": True}


def write_result(directory: Path, record: dict) -> Path:
    path = directory / f"{record['id']}.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(record))
    return path


def test_ctc_local_refuses_an_old_run_directory_before_running_any_worker(
        tmp_path, fake_paths, monkeypatch):
    """`ctc local` on an existing run directory of the older protocol: refused by this
    launcher; the directory's own (old) worker is never started."""
    from nceval.ctc import __main__ as cli
    run = tmp_path / "old-run"
    (run / "out" / "results").mkdir(parents=True)
    (run / "jobs.json").write_text("[]")
    marker = tmp_path / "old-worker-ran"
    (run / "worker.py").write_text(f"open({str(marker)!r}, 'w').write('ran')\n")
    write_result(run / "out" / "results", legacy_record("aom-ld/FourPeople_480x270_60/nanocodec-av1/q110"))
    monkeypatch.setattr(local, "load_paths", lambda: fake_paths)
    monkeypatch.setattr(local, "tool_paths", lambda references=None: {})
    with pytest.raises(SystemExit, match="older protocol"):
        cli.main(["local", "--source-dir", str(tmp_path), "--run-dir", str(run),
                  "--encoder", "nanocodec-av1", "--sequences", "FourPeople_480x270_60"])
    assert not marker.exists()


def test_ctc_stage_skip_done_refuses_old_results_and_takes_current_rates(
        tmp_path, fake_paths, monkeypatch):
    from nceval.ctc import __main__ as cli
    monkeypatch.setattr(cli, "load_paths", lambda: fake_paths)
    done = tmp_path / "done"
    qp = "aom-ld/FourPeople_480x270_60/nanocodec-av1/q110"
    write_result(done, legacy_record(qp))
    args = ["stage", "--run-dir", str(tmp_path / "run"), "--references", str(tmp_path),
            "--conditions", "aom-ld", "--encoders", "nanocodec-av1",
            "--sequences", "FourPeople_480x270_60", "--points", "1", "--skip-done", str(done)]
    with pytest.raises(SystemExit, match="older protocol"):
        cli.main(args)
    write_result(done, _record(qp, 321.0, 40.0))  # the same point, of the current protocol
    jobs = plan.plan(["aom-ld"], fake_paths, encoders=["nanocodec-av1"],
                     sequences=["FourPeople_480x270_60"], points=1)
    assert cli.finished_ids([done]) == {qp}
    cbr = next(j for j in jobs if j["kind"] == "cbr")
    assert cli.with_twin_rate(cbr, [done])["target_kbps"] == 321.0


def test_lens_reports_take_old_results_only_as_archived(tmp_path):
    record = legacy_record("aom-ld/FourPeople_480x270_60/x264-medium/q22")
    write_result(tmp_path, record)
    with pytest.raises(worker.StaleResult):
        report.load_points([tmp_path])
    assert len(report.load_points([tmp_path], archived=True)) == 1


def test_a_cbr_job_without_its_twins_rate_fails_the_run(worker_job, tmp_path):
    job = {**worker_job, "rate_of": "c/s/nanocodec-av1/q1"}  # no such twin ran or was given
    done = run_worker(staged_run(tmp_path, job))
    assert done.returncode == 1 and "no rate" in done.stdout


def test_compare_takes_a_measured_curves_sequences_only_from_its_results(tmp_path):
    """Fourth review: compare filled the measured curve's missing sequences from the stored
    points.csv. One measured sequence, with two stored (historical) sequences of the same
    curve added: n and J stay those of the measured sequence; the stored reference curve
    stays in use."""
    first, second, third = (s.name for s in conditions.CONDITIONS["aom-ld"].sequences[:3])
    results = tmp_path / "results"
    reference, historical = [], []
    for i, q in enumerate((110, 135, 160, 185)):
        psnr = 40.0 - 3 * i
        write_result(results, _record(f"aom-ld/{first}/nanocodec-av1/q{q}", 200 / 2 ** i, psnr))
        for seq in (first, second, third):
            reference.append(report.Point("aom-ld", seq, "x264-medium", "qp", q, 400 / 2 ** i,
                                          1.0, report.quality_of(_record("x", 0, psnr))))
        for seq in (second, third):  # far better than the measured curve: would pull J down
            historical.append(report.Point("aom-ld", seq, "nanocodec-av1", "qp", q, 40 / 2 ** i,
                                           1.0, report.quality_of(_record("x", 0, psnr))))

    def compared(points: list) -> dict:
        table, out = tmp_path / f"points-{len(points)}.csv", tmp_path / f"rows-{len(points)}.json"
        report.write_csv(table, report.point_rows(points))
        local.compare(argparse.Namespace(results=str(results), points=str(table),
                                         anchor="x264-medium", paired_with=None,
                                         stored_tests=None, json=str(out), ledger=None))
        [row] = json.loads(out.read_text())
        return row

    alone, with_history = compared(reference), compared(reference + historical)
    assert alone["n"] == with_history["n"] == 1
    assert alone["J"] == with_history["J"] == pytest.approx(-50.0, abs=0.5)
