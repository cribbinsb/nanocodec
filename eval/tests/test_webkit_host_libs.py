"""WebKit's host-library setup. webkit_host_libs_install (tools/web/webkit_host_libs_install.sh)
against a local fixture archive signed with a throwaway key: the newest version is resolved
from the signed indexes, and a validly signed Release for the wrong suite, stale, or without
a Date is refused. The production entry point (tools/web/webkit_host_libs.sh) takes its
source and signer from nowhere but itself. browser_engines.py's smoke bounds the setup itself."""

import email.utils
import gzip
import hashlib
import os
import sys
import shutil
import subprocess
import time
from pathlib import Path

import pytest

from nceval.clipframes import decoder_environment

REPO = Path(__file__).resolve().parents[2]
SCRIPT = REPO / "tools/web/webkit_host_libs.sh"
INSTALL = REPO / "tools/web/webkit_host_libs_install.sh"
UBUNTU_KEYRING = Path("/usr/share/keyrings/ubuntu-archive-keyring.gpg")
PACKAGES = ["libicu74", "libxml2", "libevent-2.1-7t64", "libmanette-0.2-0", "libwoff1"]
BASE_DATE = time.mktime((2024, 4, 25, 15, 10, 33, 0, 0, 0))  # noble's release; immutable

pytestmark = pytest.mark.skipif(not all(shutil.which(t) for t in ("gpg", "gpgv", "dpkg-deb", "flock")),
                                reason="needs gpg, gpgv, dpkg-deb and flock")


def deb(pool: Path, package: str, version: str) -> tuple[str, str]:
    """A tiny .deb of PACKAGE at VERSION in POOL; its pool path and SHA-256."""
    tree = pool / f"{package}-{version}"
    (tree / "DEBIAN").mkdir(parents=True)
    (tree / "DEBIAN/control").write_text(f"Package: {package}\nVersion: {version}\nArchitecture: amd64\n"
                                         "Maintainer: test <test@invalid>\nDescription: fixture\n")
    (tree / "usr/lib/x86_64-linux-gnu").mkdir(parents=True)
    (tree / f"usr/lib/x86_64-linux-gnu/{package}.version").write_text(version)
    out = pool / f"{package}_{version}_amd64.deb"
    subprocess.run(["dpkg-deb", "--root-owner-group", "-b", tree, out], check=True, capture_output=True)
    return f"pool/{out.name}", hashlib.sha256(out.read_bytes()).hexdigest()


class Archive:
    """A mirror under ROOT with its own signing key; suites are written by suite()."""

    def __init__(self, root: Path):
        self.root = root
        self.gnupg = root / "gnupg"
        self.gnupg.mkdir(mode=0o700, parents=True)
        self.gpg("--quick-gen-key", "nanocodec fixture", "ed25519", "sign", "never")
        self.keyring = root / "keyring.gpg"
        self.keyring.write_bytes(subprocess.run(["gpg", "--homedir", self.gnupg, "--export"], check=True,
                                                capture_output=True).stdout)
        (root / "pool").mkdir()

    def gpg(self, *args):
        subprocess.run(["gpg", "--homedir", self.gnupg, "--batch", "--passphrase", "", *args],
                       check=True, capture_output=True)

    def suite(self, suite: str, offers: dict[str, str], *, signed_suite: str | None = None,
              date: float | None = None, dated: bool = True, stanzas: str = ""):
        """Suite SUITE offering OFFERS (package -> version), its Release claiming
        SIGNED_SUITE and DATE (no Date field unless DATED); STANZAS is extra raw Packages text."""
        text = stanzas
        for package, version in offers.items():
            path, digest = deb(self.root / "pool", package, version)
            text += f"Package: {package}\nVersion: {version}\nFilename: {path}\nSHA256: {digest}\n\n"
        index = self.root / "dists" / suite / "main/binary-amd64/Packages.gz"
        index.parent.mkdir(parents=True)
        index.write_bytes(gzip.compress(text.encode()))
        digest = hashlib.sha256(index.read_bytes()).hexdigest()
        release = self.root / "dists" / suite / "Release"
        release.write_text(f"Suite: {signed_suite or suite}\nCodename: noble\n"
                           + (f"Date: {email.utils.formatdate(date or time.time(), usegmt=True)}\n" if dated else "")
                           + f"SHA256:\n {digest} {index.stat().st_size} main/binary-amd64/Packages.gz\n")
        self.gpg("--clearsign", "--output", release.with_name("InRelease"), release)

    def run(self, data: Path) -> subprocess.CompletedProcess:
        """webkit_host_libs_install into DATA from this archive, trusting its key."""
        return subprocess.run(["bash", "-c", 'source "$0" && webkit_host_libs_install "$@"', INSTALL,
                               data / "tools/webkit-noble-libs", self.root.as_uri(), self.keyring],
                              env=environment(), capture_output=True, text=True, timeout=120)


def environment() -> dict[str, str]:
    """Without the conda library directory cv2's import puts first (system curl fails on it)."""
    return decoder_environment()


@pytest.fixture
def archive(tmp_path):
    a = Archive(tmp_path / "mirror")
    a.suite("noble", {p: "1.0" for p in PACKAGES}, date=BASE_DATE)
    a.suite("noble-security", {"libicu74": "1.0ubuntu0.1"})
    return a


def unpacked(data: Path, package: str) -> str:
    return (data / f"tools/webkit-noble-libs/root/usr/lib/x86_64-linux-gnu/{package}.version").read_text()


def test_resolves_newest_signed_version(archive, tmp_path):
    # An update stanza with no SHA256 must not inherit the previous stanza's hash.
    archive.suite("noble-updates", {"libicu74": "1.0ubuntu0.2"},
                  stanzas="Package: libxml2\nVersion: 9.9\nFilename: pool/libxml2_9.9_amd64.deb\n\n")
    run = archive.run(tmp_path / "data")
    assert run.returncode == 0, run.stderr
    assert unpacked(tmp_path / "data", "libicu74") == "1.0ubuntu0.2"
    assert unpacked(tmp_path / "data", "libxml2") == "1.0"
    libs = tmp_path / "data/tools/webkit-noble-libs"
    assert (libs / "root/.complete").exists()
    assert not list(libs.glob("nanocodec-index.*"))


def test_wrong_suite_release_refused(archive, tmp_path):
    archive.suite("noble-updates", {}, signed_suite="noble-security")
    run = archive.run(tmp_path / "data")
    assert run.returncode == 1
    assert "noble-updates: signed Release is for suite 'noble-security'" in run.stderr


def test_stale_update_release_refused(archive, tmp_path):
    archive.suite("noble-updates", {}, date=time.time() - 30 * 86400)
    run = archive.run(tmp_path / "data")
    assert run.returncode == 1
    assert "noble-updates: signed Release is stale" in run.stderr


def test_undated_release_refused(archive, tmp_path):
    archive.suite("noble-updates", {}, dated=False)
    run = archive.run(tmp_path / "data")
    assert run.returncode == 1
    assert "noble-updates: signed Release has no Date" in run.stderr


SHIM = """#!/bin/sh
echo "$0 $*" >> {log}
{action}
"""
# curl hands back the fixture's signed noble InRelease wherever -o points; gpgv logs and refuses.
CURL_ACTION = 'while [ "$1" != -o ]; do shift; done; cp {inrelease} "$2"'


@pytest.mark.skipif(not UBUNTU_KEYRING.exists(), reason="no Ubuntu archive keyring")
def test_production_entry_ignores_test_overrides(archive, tmp_path):
    shims, log = tmp_path / "shims", tmp_path / "calls.log"
    shims.mkdir()
    inrelease = archive.root / "dists/noble/InRelease"
    for tool, action in (("curl", CURL_ACTION.format(inrelease=inrelease)), ("gpgv", "exit 1")):
        (shims / tool).write_text(SHIM.format(log=log, action=action))
        (shims / tool).chmod(0o755)
    env = {**environment(), "PATH": f"{shims}:{os.environ['PATH']}", "NC_DATA_ROOT": str(tmp_path / "data"),
           "NC_WEBKIT_TEST_MIRROR": archive.root.as_uri(), "NC_WEBKIT_TEST_KEYRING": str(archive.keyring)}
    run = subprocess.run([SCRIPT], env=env, capture_output=True, text=True, timeout=60)
    calls = log.read_text()
    assert run.returncode == 1 and "noble: InRelease signature does not verify" in run.stderr
    assert "https://archive.ubuntu.com/ubuntu/dists/noble/InRelease" in calls
    assert f"--keyring {UBUNTU_KEYRING} " in calls
    assert str(archive.root) not in calls.replace(str(inrelease), "")
    assert not (tmp_path / "data/tools/webkit-noble-libs/root/.complete").exists()


def test_smoke_bounds_webkit_setup(tmp_path, monkeypatch):
    """A hung setup is killed, process group and all, by the smoke supervisor itself,
    before any smoke child starts."""
    sys.path.insert(0, str(REPO / "tools/web"))
    import browser_engines
    pid_file = tmp_path / "sleep.pid"
    helper = tmp_path / "tools/web/webkit_host_libs.sh"
    helper.parent.mkdir(parents=True)
    helper.write_text(f"#!/bin/sh\nsleep 60 &\necho $! > {pid_file}\nwait\n")
    helper.chmod(0o755)
    monkeypatch.setattr(browser_engines, "REPO", tmp_path)
    monkeypatch.setattr(browser_engines, "WEBKIT_SETUP_TIMEOUT_S", 2)
    monkeypatch.setattr(browser_engines, "webkit_needs_host_libs", lambda: True)
    began = time.monotonic()
    result = browser_engines.smoke("webkit")
    assert result["status"] == "fail" and result["error"] == "setup failed: timed out after 2 s"
    assert time.monotonic() - began < 10
    pid = int(pid_file.read_text())
    for _ in range(50):  # the orphaned sleep is reaped by init shortly after its kill
        if not Path(f"/proc/{pid}").exists():
            break
        time.sleep(0.1)
    assert not Path(f"/proc/{pid}").exists()
