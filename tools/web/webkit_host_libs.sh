#!/usr/bin/env bash
# Playwright's WebKit on an Ubuntu 26.04 host without root (this PC; the build
# box). Playwright 1.60 ships only its Ubuntu 24.04 WebKit (WPE MiniBrowser)
# here, which needs five Ubuntu 24.04 libraries 26.04 no longer has (libicu74,
# libxml2 2.9, libevent 2.1, libmanette, libwoff1). This unpacks them under
# $NC_DATA_ROOT/tools/webkit-noble-libs/root, where
# tools/web/webkit-minibrowser.sh (the executable tools/web/browser_engines.py
# gives WebKit) puts them last on the library path. Idempotent; no root, no
# system packages touched. The work is webkit_host_libs_install.sh's; the
# source and the signer are fixed here, never taken from the environment.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/webkit_host_libs_install.sh"
webkit_host_libs_install "${NC_DATA_ROOT:-$HOME/nanocodec-data}/tools/webkit-noble-libs" \
  https://archive.ubuntu.com/ubuntu /usr/share/keyrings/ubuntu-archive-keyring.gpg
