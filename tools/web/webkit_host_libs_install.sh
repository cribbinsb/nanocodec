# webkit_host_libs_install DEST MIRROR KEYRING: the five Ubuntu 24.04 (noble)
# libraries Playwright's WebKit needs, resolved from MIRROR's signed indexes,
# verified against KEYRING and unpacked under DEST/root (DEST/root/.complete when
# done). Sourced by tools/web/webkit_host_libs.sh, the production entry point,
# which fixes MIRROR and KEYRING to the Ubuntu archive over HTTPS and the system
# keyring; eval/tests/test_webkit_host_libs.py calls it with a fixture archive.
# Reads no environment variables of its own.
#
# Versions are resolved, not pinned: each package's newest version across
# noble, noble-updates and noble-security, because Ubuntu removes a superseded
# point release from the pool (2026-12: libicu74 74.2-1ubuntu3.2 went, the
# second pinned version to 404). Integrity is the archive's own chain: gpgv
# checks each suite's InRelease against KEYRING (an explicit --keyring, so
# GNUPGHOME's keyrings are never consulted); the signed text must name the suite
# asked for (Suite, Codename noble) and be current (below); its SHA256 list
# checks Packages.gz, whose SHA256 checks the .deb. Concurrent callers are
# serialised by a lock on DEST/.lock.

# A subshell function: its exit, traps and shell options stay its own.
webkit_host_libs_install() (
set -euo pipefail
dest=$1
mirror=$2
keyring=$3
[[ -f $dest/root/.complete ]] && exit 0
codename=noble
suites=("$codename" "$codename-updates" "$codename-security")
packages=(libicu74 libxml2 libevent-2.1-7t64 libmanette-0.2-0 libwoff1)
index=main/binary-amd64/Packages.gz
# Freshness of a signed Release. The pockets are re-signed daily-to-weekly
# without Valid-Until, so an update or security Release older than
# MAX_POCKET_AGE_S is a stale (or replayed) index that may hide the newest
# fix. The base suite is immutable (signed once, at release), so it has no age
# limit. A Date more than CLOCK_SKEW_S ahead of us is implausible.
MAX_POCKET_AGE_S=$((14 * 86400))
CLOCK_SKEW_S=86400
# Transfer deadlines, so a stalled archive fails here instead of hanging the
# caller (the largest file, libicu74, is ~11 MB). -q (first) ignores ~/.curlrc.
curl_get=(curl -q -fsS --proto =https,file --connect-timeout 20 --max-time 300)
LOCK_WAIT_S=300

fail() { echo "webkit_host_libs: $*" >&2; exit 1; }
field() { awk -v k="$1:" '$1 == k { sub(/^[^:]*: */, ""); print; exit }' "$2"; }

[[ -f $keyring ]] || fail "no archive keyring at $keyring"
mkdir -p "$dest/debs" "$dest/root"
exec 9> "$dest/.lock"
flock -w "$LOCK_WAIT_S" 9 || fail "another setup has held $dest/.lock for $LOCK_WAIT_S s"
[[ -f $dest/root/.complete ]] && exit 0
work=$(mktemp -d "$dest/nanocodec-index.XXXXXX")
trap 'rm -rf -- "$work"' EXIT
now=$(date +%s)

candidates=$work/candidates  # one line per offer: package version pool-path sha256
: > "$candidates"
for suite in "${suites[@]}"; do
  signed=$work/$suite.InRelease
  release=$work/$suite.Release
  list=$work/$suite.Packages.gz
  "${curl_get[@]}" -o "$signed" "$mirror/dists/$suite/InRelease" || fail "$suite: cannot fetch InRelease"
  # --output writes only the signed text, so nothing unsigned is parsed below.
  gpgv --quiet --keyring "$keyring" --output "$release" "$signed" 2> /dev/null \
    || fail "$suite: InRelease signature does not verify"
  # One keyring signs every Ubuntu suite: the signed text must be the suite asked for.
  [[ $(field Suite "$release") == "$suite" ]] || fail "$suite: signed Release is for suite '$(field Suite "$release")'"
  [[ $(field Codename "$release") == "$codename" ]] || fail "$suite: signed Release is for codename '$(field Codename "$release")'"
  # A blank Date must not reach date(1), which reads "" as midnight today.
  date_text=$(field Date "$release")
  [[ $date_text == *[![:space:]]* ]] || fail "$suite: signed Release has no Date"
  date=$(date -d "$date_text" +%s 2> /dev/null) || fail "$suite: signed Release has an invalid Date ($date_text)"
  (( date <= now + CLOCK_SKEW_S )) || fail "$suite: signed Release is dated in the future ($date_text)"
  valid_until=$(field Valid-Until "$release")
  if [[ -n $valid_until ]]; then
    expiry=$(date -d "$valid_until" +%s 2> /dev/null) || fail "$suite: signed Release has an invalid Valid-Until"
    (( expiry > now )) || fail "$suite: signed Release expired ($valid_until)"
  elif [[ $suite != "$codename" ]]; then
    (( now - date <= MAX_POCKET_AGE_S )) || fail "$suite: signed Release is stale ($date_text)"
  fi
  sum=$(awk -v f="$index" '/^SHA256:/ { s = 1; next } /^[^ ]/ { s = 0 } s && $3 == f { print $1 }' "$release")
  [[ -n $sum ]] || fail "$suite: Release lists no $index"
  "${curl_get[@]}" -o "$list" "$mirror/dists/$suite/$index" || fail "$suite: cannot fetch $index"
  echo "$sum  $list" | sha256sum -c --quiet || fail "$suite: $index does not match its signed SHA-256"
  # Every field is reset at each stanza boundary, and a stanza is offered only
  # when it has all of version, path and hash: no value leaks between stanzas.
  zcat "$list" | awk -v want="${packages[*]}" '
    function offer() { if (p in ok && v != "" && f != "" && h != "") print p, v, f, h; p = v = f = h = "" }
    BEGIN { n = split(want, w, " "); for (i = 1; i <= n; i++) ok[w[i]] = 1 }
    /^Package: / { p = $2 } /^Version: / { v = $2 } /^Filename: / { f = $2 } /^SHA256: / { h = $2 }
    /^$/ { offer() }
    END { offer() }' >> "$candidates"
done

for package in "${packages[@]}"; do
  best=
  while read -r name version path sum; do
    [[ $name == "$package" ]] || continue
    if [[ -z $best ]] || dpkg --compare-versions "$version" gt "${best%% *}"; then
      best="$version $path $sum"
    fi
  done < "$candidates"
  [[ -n $best ]] || fail "$package: not in the $codename main amd64 index (renamed or removed?)"
  read -r version path sum <<< "$best"
  file=$dest/debs/$(basename "$path")
  if [[ ! -f $file ]]; then
    # Downloaded beside, published by rename once verified: an interrupted
    # transfer never leaves a partial .deb under the final name.
    "${curl_get[@]}" -o "$work/download.deb" "$mirror/$path" || fail "$package $version: cannot fetch $mirror/$path"
    echo "$sum  $work/download.deb" | sha256sum -c --quiet > /dev/null 2>&1 \
      || fail "$package $version: .deb does not match the index's SHA-256"
    mv -- "$work/download.deb" "$file"
  fi
  echo "$sum  $file" | sha256sum -c --quiet > /dev/null 2>&1 \
    || { rm -f -- "$file"; fail "$package $version: cached .deb does not match the index's SHA-256"; }
  dpkg-deb -x "$file" "$dest/root"
done
touch "$dest/root/.complete"
)
