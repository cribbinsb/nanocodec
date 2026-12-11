"""tools/web/publish.sh on a toy repository: a site that names a local path (in its data or a
built module) is refused before anything is copied to the gh-pages tree (the WASM build is skipped by its input stamp, so
nothing is compiled and nothing is pushed)."""

from __future__ import annotations

import hashlib
import os
import shutil
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SCRIPTS = ("tools/web/publish.sh", "tools/web/check_public_paths.py", "tools/web/build.sh")
TIMEOUT_SECONDS = 60
sys.path.insert(0, str(REPO / "tools" / "web"))
import check_public_paths as public_paths  # noqa: E402


def git(cwd: Path, *args: str) -> str:
    return subprocess.run(["git", *args], cwd=cwd, check=True, capture_output=True,
                          text=True).stdout.strip()


def publish(tmp_path: Path, data: str, module: bytes = b"\0asm\1\0\0\0"
            ) -> tuple[subprocess.CompletedProcess, Path]:
    """publish.sh of a toy site whose history data is `data` and whose built module (untracked,
    as the build leaves it) is `module`; the result and the pages tree."""
    repo, root = tmp_path / "repo", tmp_path / "data"
    git(tmp_path, "init", "-q", "-b", "main", str(repo))
    for script in SCRIPTS:
        (repo / script).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy(REPO / script, repo / script)
    (repo / "crates").mkdir()
    (repo / "crates/README").write_text("toy\n")
    (repo / "Cargo.lock").write_text("toy\n")
    (repo / "web/results/data").mkdir(parents=True)
    (repo / "web/index.html").write_text("<!doctype html>\n")
    (repo / "web/results/data/history.json").write_text(data)
    env = {**os.environ, "NC_DATA_ROOT": str(root), "GIT_AUTHOR_NAME": "t",
           "GIT_AUTHOR_EMAIL": "t@t", "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@t"}
    git(repo, "add", "-A")
    subprocess.run(["git", "commit", "-qm", "site"], cwd=repo, env=env, check=True)
    # The persistent publish tree with its last build, stamped as current: no build runs.
    tree = root / "worktrees/demo-publish"
    git(repo, "worktree", "add", "-q", "--detach", str(tree), "main")
    (tree / "web/pkg").mkdir()
    (tree / "web/pkg/nc_web_bg.wasm").write_bytes(module)
    objects = "".join(git(repo, "rev-parse", f"HEAD:{p}") + "\n"
                      for p in ("crates", "Cargo.lock", "tools/web/build.sh"))
    (root / "targets/demo-publish").mkdir(parents=True)
    (root / "targets/demo-publish/publish-inputs").write_text(
        hashlib.sha256(objects.encode()).hexdigest()[:16] + "\n")
    (root / "run").mkdir()
    pages = root / "worktrees/gh-pages"
    pages.mkdir()
    result = subprocess.run(["bash", str(tree / "tools/web/publish.sh"), "toy"], cwd=tree, env=env,
                            text=True, capture_output=True, timeout=TIMEOUT_SECONDS)
    return result, pages


def test_results_data_naming_a_local_path_is_refused_before_the_copy(tmp_path):
    result, pages = publish(tmp_path, '{"views": {"c8i": {"source": "/home/someone/r.json"}}}\n')
    assert result.returncode != 0
    assert "names a local path" in result.stdout + result.stderr
    assert "build skipped" in result.stdout  # the toy never compiles
    assert not any(pages.iterdir())  # nothing copied, nothing pushed


def test_a_built_module_naming_a_local_path_is_refused_before_the_copy(tmp_path):
    module = b"\0asm\1\0\0\0/home/someone/.cargo/registry/src/x/externref.rs"
    result, pages = publish(tmp_path, '{"views": {}}\n', module)
    assert result.returncode != 0
    assert "nc_web_bg.wasm: names /home/" in result.stdout + result.stderr
    assert not any(pages.iterdir())


def test_every_file_the_copy_transfers_is_a_file_the_scan_reads(tmp_path):
    """publish.sh's rsync takes its excludes from the scanner: a file it would copy (here an
    installed package's metadata, untracked, naming a path) is never one the scan skipped."""
    web = tmp_path / "web"
    for name in ("index.html", "pkg/nc_web_bg.wasm", "node_modules/a/meta.json",
                 "tests/page.py", "docs/tests/x.html", "results/data/history.json", ".nojekyll"):
        (web / name).parent.mkdir(parents=True, exist_ok=True)
        (web / name).write_text("{}")
    excludes = subprocess.run(["python3", REPO / "tools/web/check_public_paths.py", "--excludes"],
                              check=True, capture_output=True, text=True).stdout.split()
    assert "node_modules" in excludes
    listed = subprocess.run(
        ["rsync", "-a", "--dry-run", "--out-format=%n", *(f"--exclude={e}" for e in excludes),
         f"{web}/", str(tmp_path / "pages")], check=True, capture_output=True, text=True).stdout
    copied = {line for line in listed.split() if not line.endswith("/")}
    scanned = {str(p.relative_to(web)) for p in public_paths.files_under(web)}
    assert copied == scanned == {"index.html", "pkg/nc_web_bg.wasm", "results/data/history.json"}
