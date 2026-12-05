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
from nceval import sealing  # noqa: E402

pytestmark = pytest.mark.skipif(shutil.which("ffmpeg") is None, reason="needs ffmpeg")


@pytest.fixture
def rated(tmp_path, monkeypatch):
    """A rated manifest of two clips from a 10 fps source, the first built at 12 fps (off rate),
    and the current raw store holding both."""
    source = tmp_path / "source.mkv"
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i",
                    "testsrc=s=64x36:r=10:d=16", "-c:v", "ffv1", str(source)], check=True)
    rows = [{"name": n, "source": str(source), "start": start, "frames": 60, "fps": fps,
             "width": 64, "height": 36, "content_class": "test", "source_kbps": 100.0}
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
    return manifest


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
    raw = rated.parents[1] / "data/clips/bench_raw/rated-v2"
    assert (raw / "ho_ok.yuv.zst").resolve().read_bytes() == b"current"
    assert (raw / "ho_off.yuv.zst").stat().st_size > 0
    with pytest.raises(SystemExit, match="exist"):
        rated_rebuild.main([str(rated), "v2", "ho_off"])
