"""The rated-clip rebuild for the next measurement (eval/clipset/rated_rebuild.py): refused
without the release switch, a dry run writes nothing and reports the source's real rate, and a
run rebuilds only the named clip frame for frame, overwriting nothing."""

import json
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "clipset"))
import rated_rebuild  # noqa: E402
from nceval import benchwindows, sealing  # noqa: E402

pytestmark = pytest.mark.skipif(shutil.which("ffmpeg") is None, reason="needs ffmpeg")


@pytest.fixture
def rated(tmp_path, monkeypatch):
    """A rated manifest of two clips from a 10 fps source, the first built at 12 fps (off rate),
    and the current raw store holding both."""
    source = tmp_path / "source.mkv"
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i",
                    "testsrc=s=64x36:r=10:d=16", "-c:v", "ffv1", str(source)], check=True)
    rows = [{"name": n, "source": str(source), "start": start, "frames": 60, "fps": fps,
             "width": 64, "height": 36, "content_class": "test", "source_kbps": 100.0,
             "stored_kbps": 120.0}
            for n, start, fps in (("ho_off", 1.0, 12), ("ho_ok", 9.0, 10.0))]
    manifest = tmp_path / "manifest" / "rated-bp4.manifest.json"
    manifest.parent.mkdir()
    manifest.write_text(json.dumps({"clips": rows}))
    store = tmp_path / "data/clips/bench_raw/bp4-rated"
    store.mkdir(parents=True)
    for row in rows:
        (store / f"{row['name']}.yuv.zst").write_bytes(b"current")
    monkeypatch.setattr(rated_rebuild, "DATA", tmp_path / "data")
    monkeypatch.setitem(rated_rebuild.RAW_STORES, "rated-bp4", "bp4-rated")
    monkeypatch.setenv(sealing.RELEASE_ENV, "1")
    # the seal reads this directory: the rated manifest and its versions, no other sealed set
    for name in ("ctc.json", "vc1k.json"):
        (manifest.parent / name).write_text(json.dumps({"clips": []}))
    (manifest.parent / "sel.json").write_text(json.dumps({"clips": [], "excluded": {}}))
    monkeypatch.setattr(benchwindows, "CLIPSET_DIR", manifest.parent)
    monkeypatch.setattr(benchwindows, "MANIFESTS", (manifest.name,))
    monkeypatch.setattr(benchwindows, "VERSIONED_STEMS", ("rated",))
    monkeypatch.setattr(benchwindows, "RATED_SEQUENCES", "ctc.json")
    monkeypatch.setattr(benchwindows, "RATED_VC1K", "vc1k.json")
    monkeypatch.setattr(benchwindows, "VC1K_SELECTION", "sel.json")
    monkeypatch.setattr(benchwindows, "CERTIFIED", tmp_path / "certified.json")
    benchwindows.sealed.cache_clear()
    yield manifest
    benchwindows.sealed.cache_clear()


def test_refused_without_the_release_switch(rated, monkeypatch):
    monkeypatch.delenv(sealing.RELEASE_ENV)
    with pytest.raises(SystemExit, match="refused"):
        rated_rebuild.main(["--dry-run", str(rated), "v2", "ho_off"])


def test_a_dry_run_writes_nothing_and_reports_the_real_rate(rated, capsys):
    before = sorted(p for p in rated.parents[1].rglob("*"))
    assert rated_rebuild.main(["--dry-run", str(rated), "v2", "ho_off", "ho_ok"]) == 0
    out = capsys.readouterr().out
    assert "ho_off: rated 60 frames at 12.0 fps; source 10.0 fps -> 60 at 10.0" in out
    assert "OFF RATE" in out.split("ho_ok")[0] and "OFF RATE" not in out.split("ho_ok")[1]
    assert sorted(p for p in rated.parents[1].rglob("*")) == before


def test_a_run_rebuilds_the_named_clip_and_overwrites_nothing(rated):
    try:
        rated_rebuild.clip_decoder()
    except (RuntimeError, SystemExit, FileNotFoundError):
        pytest.skip("no pinned clip decoder")
    assert rated_rebuild.main([str(rated), "v2", "ho_off"]) == 0
    new = json.loads(rated.with_name("rated-v2.manifest.json").read_text())["clips"]
    off, ok = new
    assert (off["frames"], off["fps"], off["bp4_build"]["fps"]) == (60, 10.0, 12)
    assert off["build"].startswith("builder-verified") and ok["build"] == "BP-4 build"
    # the builder's rates (Astra's review of the manifests): the stored file's bitrate, and the
    # source rate capped at it, keeping the BP-4 row's stricter limit
    stored = rated_rebuild.build_pool.stored_rate(Path(off["stored"]), 60, 10.0)
    assert off["stored_kbps"] == round(stored, 1)
    assert off["source_kbps"] == round(min(stored, 100.0), 1)
    assert (off["bp4_build"]["source_kbps"], ok["source_kbps"]) == (100.0, 100.0)
    # a manifest written before the rates were carried is corrected in place from its files
    target = rated.with_name("rated-v2.manifest.json")
    data = json.loads(target.read_text())
    for k in ("stored_kbps", "source_kbps"):  # the row as first written: the BP-4 rates
        data["clips"][0][k] = data["clips"][0]["bp4_build"].pop(k)
    target.write_text(json.dumps(data))
    before = target.read_bytes()
    assert rated_rebuild.main(["--dry-run", "--refresh-rates", str(target)]) == 0
    assert target.read_bytes() == before  # a dry run writes nothing
    assert rated_rebuild.main(["--refresh-rates", str(target)]) == 0
    assert json.loads(target.read_text())["clips"] == new
    raw = rated.parents[1] / "data/clips/bench_raw/rated-v2"
    assert (raw / "ho_ok.yuv.zst").resolve().read_bytes() == b"current"
    assert (raw / "ho_off.yuv.zst").stat().st_size > 0
    with pytest.raises(SystemExit, match="exist"):
        rated_rebuild.main([str(rated), "v2", "ho_off"])
    # the rebuilt cut is sealed as soon as its manifest exists (Astra's review): its interval and
    # both hashes, and an exact copy of the rebuilt clip is refused as dev material
    benchwindows.sealed.cache_clear()
    sealed = benchwindows.sealed()
    assert {off["sha256"], off["decoded_sha256"]} <= sealed.hashes
    assert any(w.manifest == "rated-v2.manifest.json" and
               (w.start, w.end) == (off["source_first"], off["source_end"])
               for ws in sealed.windows.values() for w in ws)
    assert [n for n, _ in benchwindows.sealed_rows()] == ["rated-bp4.manifest.json"] * 2 + \
        ["rated-v2.manifest.json"]  # its BP-4 rows are sealed in the BP-4 manifest
    stored = Path(off["stored"])
    copy = stored.with_name("renamed_copy.mp4")
    shutil.copyfile(stored, copy)
    dev = {"name": "dev", "source": str(copy), "start": 0.0, "frames": 60, "fps": 10.0,
           "recipe": "r", "source_first": 0.0, "source_end": 6.0,
           "source_id": benchwindows.fingerprint(copy), "decoded_sha256": off["decoded_sha256"]}
    assert any("duplicate" in p for p in benchwindows.problems(dev))
