"""preset_identity's content-keyed stream cache and --changed-only codec selection
(tools/dev/preset_identity.py, tools/dev/preset_identity_cache.py)."""

import importlib.util
import json
import os
import stat
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]


def load(name):
    spec = importlib.util.spec_from_file_location(name, ROOT / "tools" / "dev" / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


cache = load("preset_identity_cache")
preset_identity = load("preset_identity")

#: A stand-in encoder: its stream is its arguments (output path left out); each run
#: appends a line to $FAKE_LOG; `--fail` exits 1.
FAKE = """#!/usr/bin/env python3
import os, sys
args = sys.argv[1:]
with open(os.environ["FAKE_LOG"], "a") as log:
    log.write("run\\n")
if "--fail" in args:
    sys.exit("boom")
out = args[args.index("--output") + 1]
open(out, "w").write(" ".join(args[:args.index("--output")]))
"""


@pytest.fixture
def clip(tmp_path):
    path = tmp_path / "clip.yuv"
    path.write_bytes(bytes(range(256)) * 100)
    return path


@pytest.fixture
def fake(tmp_path, monkeypatch):
    binary = tmp_path / "nanocodec"
    binary.write_text(FAKE)
    binary.chmod(binary.stat().st_mode | stat.S_IXUSR)
    log = tmp_path / "runs.log"
    monkeypatch.setenv("FAKE_LOG", str(log))
    return binary, log


def args_for(clip, frames="1"):
    return ["encode", "--codec", "h264", "--frames", frames, "--input", str(clip), "--qp", "32"]


def key(args, env=None, strip=False, cpu="x86_64 c"):
    return cache.encode_key(args, env or {}, strip, cache.ClipHashes(), cpu)


def test_key_is_stable_and_ignores_the_clip_path(clip, tmp_path):
    same = tmp_path / "elsewhere.yuv"
    same.write_bytes(clip.read_bytes())
    assert key(args_for(clip)) == key(args_for(clip)) == key(args_for(same))


def test_key_changes_with_every_input(clip, tmp_path, monkeypatch):
    base = key(args_for(clip))
    other = tmp_path / "other.yuv"
    other.write_bytes(b"\x01" + clip.read_bytes()[1:])
    assert key(args_for(other)) != base  # clip bytes
    assert key(args_for(clip)[:-1] + ["30"]) != base  # arguments
    assert key(args_for(clip), env={"NC_DSP_ISA": "scalar"}) != base  # side env
    assert key(args_for(clip), strip=True) != base
    assert key(args_for(clip), cpu="aarch64 c") != base
    monkeypatch.setenv("NC_DSP_ISA", "avx2")
    assert key(args_for(clip)) != base  # the environment the encoder reads


def test_key_hashes_only_the_bytes_read(clip, tmp_path, monkeypatch):
    monkeypatch.setattr(cache, "BYTES_PER_FRAME", 1000)
    tail = tmp_path / "tail.yuv"
    tail.write_bytes(clip.read_bytes()[:1000] + b"different tail")
    assert key(args_for(clip)) == key(args_for(tail))
    assert key(args_for(clip, "2")) != key(args_for(tail, "2"))


def test_binary_bytes_pick_the_store(fake, tmp_path):
    binary, _ = fake
    first = cache.StreamCache(binary, tmp_path / "store")
    binary.write_text(FAKE + "# rebuilt\n")
    assert cache.StreamCache(binary, tmp_path / "store").path != first.path


def encoder(binary, directory):
    store = cache.StreamCache(binary, directory)
    return preset_identity.Encoder(binary, {}, store, cache.ClipHashes(), "cpu"), store


def test_hit_skips_the_encode(fake, clip, tmp_path):
    binary, log = fake
    directory = tmp_path / "store"
    side, store = encoder(binary, directory)
    first = side.hash(args_for(clip), tmp_path, None)
    store.save()
    again, _ = encoder(binary, directory)
    assert again.hash(args_for(clip), tmp_path, None) == first
    assert (again.run, again.cached) == (0, 1)
    assert log.read_text().count("run") == 1
    assert len(json.loads(store.path.read_text())) == 1


def test_failures_are_never_stored(fake, clip, tmp_path):
    binary, log = fake
    directory = tmp_path / "store"
    side, store = encoder(binary, directory)
    assert side.hash(args_for(clip) + ["--fail"], tmp_path, None)[0].startswith("FAILED")
    store.save()
    again, _ = encoder(binary, directory)
    assert again.hash(args_for(clip) + ["--fail"], tmp_path, None)[0].startswith("FAILED")
    assert (again.run, again.cached) == (1, 0)
    assert not store.path.exists()


def test_prune_keeps_the_newest(tmp_path):
    for i in range(5):
        path = tmp_path / f"{i}.json"
        path.write_text("{}")
        os.utime(path, (i, i))
    assert cache.prune(tmp_path, keep=2) == 3
    assert sorted(p.name for p in tmp_path.glob("*.json")) == ["3.json", "4.json"]


@pytest.mark.parametrize("paths, codecs", [
    (["crates/nc-vp9/src/lib.rs"], ["vp9"]),
    (["crates/nc-encoder/presets/av1/fast.toml"], ["av1"]),
    (["docs/STATUS.md"], []),
    (["crates/nc-dsp/src/lib.rs"], list(preset_identity.CODECS)),
])
def test_changed_only_follows_the_conformance_plan(paths, codecs):
    assert preset_identity.codecs_for_paths(paths) == codecs


def test_changed_only_never_passes_a_side_difference_it_did_not_check(monkeypatch, capsys):
    """External review 2026-12-04: the same clean build on both sides with --new-param gave an
    empty commit diff, printed "0/0 streams identical" and exited 0 without coding a stream.
    The side difference now keeps every requested codec (the encodes are reached)."""
    identity = load("preset_identity")
    monkeypatch.setattr(identity, "changed_codecs", lambda *_: ([], "a..a reaches no codec"))
    monkeypatch.setattr(identity, "binary_arg", Path)  # names, not built binaries

    class Reached(Exception):
        pass

    def reached(a):
        raise Reached(a.codecs)
    monkeypatch.setattr(identity, "on_build_box", reached)
    for side in (["--new-param", "analysis.x=1"], ["--new-env", "NC_DSP_ISA=scalar"],
                 ["--new-recon-read"], ["--old-param", "analysis.x=0"]):
        with pytest.raises(Reached, match="h264,av1"):
            identity.main(["bin", "bin", "--codecs", "h264,av1", "--changed-only", *side])
    assert "0/0 streams identical" not in capsys.readouterr().out


def test_changed_only_with_no_codec_reached_is_an_error_unless_allowed(monkeypatch, capsys):
    identity = load("preset_identity")
    monkeypatch.setattr(identity, "changed_codecs", lambda *_: ([], "a..b reaches no codec"))
    monkeypatch.setattr(identity, "binary_arg", Path)
    assert identity.main(["old", "new", "--changed-only"]) == 1
    assert "refused: nothing checked" in capsys.readouterr().out
    assert identity.main(["old", "new", "--changed-only", "--allow-empty"]) == 0
    out = capsys.readouterr().out
    assert "nothing checked" in out and "streams identical" not in out
