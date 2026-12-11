#!/bin/bash
# nc-remote build box: one-time setup, run as the ubuntu user over SSH by
# tools/dev/nc_remote.py when the box has no current marker (a fresh Ubuntu
# image; the baked AMI already has it). Installs what builds, tests, clippy,
# callgrind, fuzzing and the conformance runs need. The anchors and conformance
# corpora are not installed here: every run checks and restores them from the PC
# (tools/dev/nc_remote_data.py).
#
# The Rust toolchains are the PC's exactly (nc_remote.py reads them there):
# stable @RUST_STABLE@ as the default, and the nightly of commit
# @NIGHTLY_HASH@ (dist date @NIGHTLY_DATE@) under the name `nightly`, so a
# clippy or rustc verdict on the box is the one landing and verify give.
set -euo pipefail

MARKER=/home/ubuntu/ncbox/provisioned-@PROVISION_VERSION@

export DEBIAN_FRONTEND=noninteractive
sudo apt-get -qq update
sudo apt-get -qq install -y --no-install-recommends \
  build-essential pkg-config clang lld cmake ninja-build nasm yasm meson \
  autoconf automake libtool xxd \
  valgrind python3 python3-venv python3-pip python3-xxhash python3-numpy \
  rsync git zstd curl unzip ffmpeg nodejs npm wabt > /dev/null

if [ ! -x "$HOME/.cargo/bin/rustup" ]; then
  curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain none
fi
source "$HOME/.cargo/env"
# The targets check.sh builds and lints: the browser module, the WASI checkasm, the
# aarch64 cross-check.
rustup toolchain install @RUST_STABLE@ --profile minimal -c clippy -c rustfmt -c llvm-tools \
  -t wasm32-unknown-unknown -t wasm32-wasip1 -t aarch64-unknown-linux-gnu
rustup default @RUST_STABLE@
nightly=nightly-@NIGHTLY_DATE@
rustup toolchain install "$nightly" --profile minimal -c miri -c rust-src -c llvm-tools-preview
got=$(rustup run "$nightly" rustc -vV | sed -n 's/^commit-hash: //p')
if [ "$got" != @NIGHTLY_HASH@ ]; then
  echo "FAILED: $nightly is commit $got, the PC's nightly is @NIGHTLY_HASH@" >&2
  exit 1
fi
# `cargo +nightly` must mean the pinned one. rustup refuses `nightly` as a
# custom (linked) name, so the channel's directory is made a link to the
# dated toolchain: `nightly` is then installed and resolves to it (as on the
# PC, where the channel was installed then and never updated). A floating
# `stable` from an older image stays installed but is not the default:
# removing it would break builds running on the box.
toolchains=$HOME/.rustup/toolchains
host=x86_64-unknown-linux-gnu
if [ "$(readlink "$toolchains/nightly-$host")" != "$nightly-$host" ]; then
  rustup toolchain uninstall nightly > /dev/null 2>&1 || true
  ln -sfn "$nightly-$host" "$toolchains/nightly-$host"
fi
got=$(rustc +nightly -vV | sed -n 's/^commit-hash: //p')
[ "$got" = @NIGHTLY_HASH@ ] || { echo "FAILED: +nightly is $got" >&2; exit 1; }

# The evaluation harness's Python packages (nceval: the standards lens, eval
# tests), in a venv that nc_remote_job.py puts first on every job's PATH.
python3 -m venv "$HOME/ncbox/venv"
"$HOME/ncbox/venv/bin/pip" install -q --upgrade pip
# the packages: the one list the user-data (nc_remote_box.sh) writes at every launch
[ -f "$HOME/ncbox/requirements.txt" ] ||
  { echo "FAILED: no ~/ncbox/requirements.txt (the user-data has not run)" >&2; exit 1; }
"$HOME/ncbox/venv/bin/pip" install -q -r "$HOME/ncbox/requirements.txt" \
  playwright==@PLAYWRIGHT_VERSION@
# The page tests' Chromium (tools/ci/browser_smoke.sh). Playwright 1.60 does not know
# Ubuntu 26.04: it installs and runs its Ubuntu 24.04 build (the job environment sets
# the same override, tools/dev/nc_remote_job.py), with the libraries it lacks here.
# Noto Sans as the PC's sans-serif: with DejaVu the results page measured 37 px wider
# on a phone and results-pages.py failed (2026-11-21).
sudo apt-get -qq install -y libxcomposite1 libxdamage1 libatk1.0-0t64 libatk-bridge2.0-0t64 \
  libatspi2.0-0t64 libcups2t64 libgtk-3-0t64 fonts-noto-core > /dev/null
# WebKit's media libraries (GStreamer: it does not start without them) and the rest of
# Playwright's Ubuntu 24.04 WebKit dependencies that 26.04 has under the same names.
sudo apt-get -qq install -y gstreamer1.0-libav gstreamer1.0-plugins-base gstreamer1.0-plugins-good \
  gstreamer1.0-plugins-bad libgstreamer-gl1.0-0 libgstreamer-plugins-bad1.0-0 \
  libgstreamer-plugins-base1.0-0 libgstreamer1.0-0 libharfbuzz-icu0 libhyphen0 libsecret-1-0 \
  libenchant-2-2 libflite1 libavif16 libwebpdemux2 libopenjp2-7 libxslt1.1 libgles2 libevdev2 \
  libgudev-1.0-0 libepoxy0 libopus0 liblcms2-2 libwayland-egl1 libwayland-server0 > /dev/null
# Firefox and WebKit for the multi-engine check (tools/web/browser_engines.py, which
# unpacks the Ubuntu 24.04 libraries WebKit lacks here: tools/web/webkit_host_libs.sh,
# so the install's host check, which would fail on them, is skipped).
PLAYWRIGHT_HOST_PLATFORM_OVERRIDE=@PLAYWRIGHT_PLATFORM@ PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS=1 \
  "$HOME/ncbox/venv/bin/python" -m playwright install chromium chromium-headless-shell firefox webkit > /dev/null

# wasm-bindgen-cli, the version Cargo.lock pins, where tools/web/build.sh looks for
# it: the release the PC uses (its tarball's SHA-256 checked).
bindgen=$HOME/nanocodec-data/tools/browser-demo
if [ ! -x "$bindgen/wasm-bindgen-@WASM_BINDGEN_VERSION@-x86_64-unknown-linux-musl/wasm-bindgen" ]; then
  mkdir -p "$bindgen"
  curl -sSfL -o "$bindgen/wasm-bindgen.tar.gz" \
    "https://github.com/rustwasm/wasm-bindgen/releases/download/@WASM_BINDGEN_VERSION@/wasm-bindgen-@WASM_BINDGEN_VERSION@-x86_64-unknown-linux-musl.tar.gz"
  echo "@WASM_BINDGEN_SHA256@  $bindgen/wasm-bindgen.tar.gz" | sha256sum -c --quiet
  tar -C "$bindgen" -xzf "$bindgen/wasm-bindgen.tar.gz"
fi

touch "$MARKER"
echo "provisioned: $(rustc --version), $(cargo clippy --version), $(rustc +nightly --version), $(valgrind --version), $(python3 --version)"
