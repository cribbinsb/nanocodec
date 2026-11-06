#!/usr/bin/env bash
# Conformance smoke test for nanocodec's own streams (CLAUDE.md "Testing").
#
# Encodes synthetic noisy test patterns over a matrix of sizes (including
# sizes that are not superblock multiples), block sizes and quantisers, then
# requires the encoder's reconstruction to be bit-identical to the output of
# every standard decoder: aomdec, dav1d and ffmpeg (libdav1d).
#
# Needs the pinned decoders from tools/anchors/build_anchors.sh and a release
# build of nanocodec (cargo build --release -p nc-cli).

set -euo pipefail

REPO=$(cd "$(dirname "$0")/../.." && pwd)
ANCHORS=${NC_ANCHORS:-$HOME/nanocodec-data/anchors/$(uname -m)}/bin
NANOCODEC=${NANOCODEC:-$REPO/target/release/nanocodec}
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

# width height base_q_idx block frames
MATRIX=(
  "352 288 100 16 3"
  "352 288 100 8 3"
  "640 360 1 16 2"     # lowest quantiser: exercises Golomb-coded levels
  "640 360 255 16 2"   # highest quantiser
  "200 120 30 8 2"     # neither dimension a multiple of 16
  "64 64 5 16 2"
  "1280 720 150 16 2"
  "1920 1080 120 16 1"
)

md5() { md5sum <"$1" | cut -d' ' -f1; }

failures=0
for entry in "${MATRIX[@]}"; do
  read -r w h q block frames <<<"$entry"
  src=$WORK/src.yuv stream=$WORK/out.ivf recon=$WORK/recon.yuv
  ffmpeg -v error -y -f lavfi -i "testsrc2=s=${w}x${h}:r=30,noise=alls=20:allf=t" \
    -frames:v "$frames" -pix_fmt yuv420p -f rawvideo "$src"
  "$NANOCODEC" encode --codec av1 --input "$src" --width "$w" --height "$h" --fps 30 \
    --qp "$q" --frames "$frames" --block "$block" --output "$stream" --recon "$recon"
  "$ANCHORS/aomdec" --rawvideo --i420 -o "$WORK/aomdec.yuv" "$stream"
  "$ANCHORS/dav1d" -q -i "$stream" -o "$WORK/dav1d.yuv"
  ffmpeg -v error -y -xerror -c:v libdav1d -i "$stream" -f rawvideo -pix_fmt yuv420p "$WORK/ffmpeg.yuv"
  want=$(md5 "$recon")
  status=PASS
  for dec in aomdec dav1d ffmpeg; do
    [[ $(md5 "$WORK/$dec.yuv") == "$want" ]] || status="FAIL($dec)"
  done
  [[ $status == PASS ]] || failures=$((failures + 1))
  printf '%-10s q%-3s block %-2s %5d bytes  %s\n' "${w}x${h}" "$q" "$block" "$(stat -c%s "$stream")" "$status"
done

if ((failures)); then
  echo "nanocodec conformance: $failures failure(s)"
  exit 1
fi
echo "nanocodec conformance: all streams bit-exact with aomdec, dav1d and ffmpeg"
