#!/usr/bin/env bash
# Conformance smoke test for nanocodec's own streams (CLAUDE.md "Testing").
#
# Encodes synthetic noisy test patterns over a matrix of sizes (including
# sizes that are not superblock multiples), block sizes and quantisers, then
# requires the encoder's reconstruction to be bit-identical to the output of
# every standard decoder: aomdec, dav1d and ffmpeg (libdav1d) for AV1; the
# HM reference decoder and ffmpeg for HEVC; the JM reference decoder and
# ffmpeg for H.264.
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

# HEVC: width height QP block frames (sizes must be multiples of 8).
HEVC_MATRIX=(
  "352 288 32 16 3"
  "352 288 32 8 3"
  "352 288 22 32 2"
  "640 360 0 16 2"     # lowest QP: exercises Exp-Golomb-coded levels
  "640 360 51 16 2"    # highest QP
  "200 120 30 8 2"     # neither dimension a multiple of 16
  "64 64 12 32 2"
  "1280 720 37 16 2"
  "1920 1080 30 32 1"
)

for entry in "${HEVC_MATRIX[@]}"; do
  read -r w h q block frames <<<"$entry"
  src=$WORK/src.yuv stream=$WORK/out.hevc recon=$WORK/recon.yuv
  ffmpeg -v error -y -f lavfi -i "testsrc2=s=${w}x${h}:r=30,noise=alls=20:allf=t" \
    -frames:v "$frames" -pix_fmt yuv420p -f rawvideo "$src"
  "$NANOCODEC" encode --codec hevc --input "$src" --width "$w" --height "$h" --fps 30 \
    --qp "$q" --frames "$frames" --block "$block" --output "$stream" --recon "$recon"
  "$ANCHORS/TAppDecoder" -b "$stream" -o "$WORK/hm.yuv" -d 8 >/dev/null
  ffmpeg -v error -y -xerror -err_detect explode -f hevc -i "$stream" -f rawvideo \
    -pix_fmt yuv420p "$WORK/ffmpeg.yuv"
  want=$(md5 "$recon")
  status=PASS
  for dec in hm ffmpeg; do
    [[ $(md5 "$WORK/$dec.yuv") == "$want" ]] || status="FAIL($dec)"
  done
  [[ $status == PASS ]] || failures=$((failures + 1))
  printf 'hevc %-10s qp%-3s block %-2s %7d bytes  %s\n' "${w}x${h}" "$q" "$block" "$(stat -c%s "$stream")" "$status"
done

  [[ $status == PASS ]] || failures=$((failures + 1))
  printf 'h264 %-10s qp%-3s %7d bytes  %s\n' "${w}x${h}" "$q" "$(stat -c%s "$stream")" "$status"
done

if ((failures)); then
  echo "nanocodec conformance: $failures failure(s)"
  exit 1
fi
echo "nanocodec conformance: all streams bit-exact with the standard decoders"
