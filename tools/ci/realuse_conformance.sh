#!/usr/bin/env bash
# Conformance of the opt-in deployment features (docs/handoff/realuse.md):
# colour signalling (H.264/HEVC VUI, AV1 color_config).
#
# For every codec and setting: the stream must decode bit-exactly against
# the encoder's reconstruction with every standard decoder (JM + ffmpeg,
# HM + ffmpeg, aomdec + dav1d + ffmpeg) and with our own decoder, and
# ffprobe must report the signalled colour description.
#
# Needs the pinned decoders from tools/anchors/build_anchors.sh and a release
# build of nanocodec (cargo build --release -p nc-cli).

set -euo pipefail

REPO=$(cd "$(dirname "$0")/../.." && pwd)
ANCHORS=${NC_ANCHORS:-$HOME/nanocodec-data/anchors/$(uname -m)}/bin
NANOCODEC=${NANOCODEC:-$REPO/target/release/nanocodec}
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

# 202x98 is not a block multiple in any codec, so cropping is exercised too.
W=202 H=98 FRAMES=6 PERIOD=3

# Colour settings: nanocodec flags | expected ffprobe "range,primaries,transfer,space".
COLOUR_CASES=(
  "--colour bt709 --range full|pc,bt709,bt709,bt709"
  "--colour bt601|tv,smpte170m,smpte170m,smpte170m"
  "--colour bt601-625 --range limited|tv,bt470bg,smpte170m,bt470bg"
  "--range full|pc,unknown,unknown,unknown"
)

md5() { md5sum <"$1" | cut -d' ' -f1; }

ffmpeg -v error -y -f lavfi \
  -i "testsrc2=s=${W}x${H}:r=30,scroll=horizontal=0.013:vertical=0.007,noise=alls=12:allf=t" \
  -frames:v "$FRAMES" -pix_fmt yuv420p -f rawvideo "$WORK/src.yuv"

# Decode $2 (codec $1) with every standard decoder into $WORK/<decoder>.yuv
# and print the decoder names. ffmpeg writes its native pixel format, so a
# full-range stream is not range-converted.
standard_decode() {
  local codec=$1 stream=$2
  case $codec in
    h264)
      (cd "$WORK" && "$ANCHORS/ldecod" -i "$stream" -o "$WORK/jm.yuv" >/dev/null)
      ffmpeg -v error -y -xerror -err_detect explode -f h264 -i "$stream" -f rawvideo "$WORK/ffmpeg.yuv"
      echo jm ffmpeg ;;
    hevc)
      "$ANCHORS/TAppDecoder" -b "$stream" -o "$WORK/hm.yuv" -d 8 >/dev/null
      ffmpeg -v error -y -xerror -err_detect explode -f hevc -i "$stream" -f rawvideo "$WORK/ffmpeg.yuv"
      echo hm ffmpeg ;;
    av1)
      "$ANCHORS/aomdec" --rawvideo --i420 -o "$WORK/aomdec.yuv" "$stream"
      "$ANCHORS/dav1d" -q -i "$stream" -o "$WORK/dav1d.yuv"
      ffmpeg -v error -y -xerror -c:v libdav1d -i "$stream" -f rawvideo "$WORK/ffmpeg.yuv"
      echo aomdec dav1d ffmpeg ;;
  esac
}

failures=0
for codec in h264 hevc av1; do
  case $codec in h264) q=30 ext=264 ;; hevc) q=32 ext=hevc ;; av1) q=120 ext=ivf ;; esac
  for entry in "${COLOUR_CASES[@]}"; do
    flags=${entry%%|*} expected=${entry##*|}
    stream=$WORK/out.$ext recon=$WORK/recon.yuv
    # shellcheck disable=SC2086 # flags are intentionally word-split
    "$NANOCODEC" encode --codec "$codec" --input "$WORK/src.yuv" --width "$W" --height "$H" \
      --fps 30 --qp "$q" --frames "$FRAMES" --intra-period "$PERIOD" $flags \
      --output "$stream" --recon "$recon"
    want=$(md5 "$recon")
    status=PASS
    for dec in $(standard_decode "$codec" "$stream"); do
      [[ $(md5 "$WORK/$dec.yuv") == "$want" ]] || status="FAIL($dec)"
    done
    "$NANOCODEC" decode --codec "$codec" --input "$stream" --output "$WORK/own.yuv"
    [[ $(md5 "$WORK/own.yuv") == "$want" ]] || status="FAIL(own)"
    got=$(ffprobe -v error -select_streams v:0 \
      -show_entries stream=color_range,color_primaries,color_transfer,color_space \
      -of csv=p=0 "$stream" | head -1)
    [[ $got == "$expected" ]] || status="FAIL(ffprobe $got)"
    [[ $status == PASS ]] || failures=$((failures + 1))
    printf '%-5s %-36s %-40s %s\n' "$codec" "$flags" "$got" "$status"
  done
done

if ((failures)); then
  echo "realuse conformance: $failures failure(s)"
  exit 1
fi
echo "realuse conformance: all streams bit-exact with the standard decoders and our own"
