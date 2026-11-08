#!/usr/bin/env bash
# Conformance of hierarchical-P (temporal layer) streams and of their lower
# operating points (DESIGN_NOTES.md §6.1, docs/handoff/hierarchical-p.md).
#
# For each codec and structure (2 and 3 temporal layers) a moving, noisy
# test pattern is encoded with keys that interrupt mini-GOPs (intra period
# not a multiple of the mini-GOP) and one picture size that needs cropping.
# The full stream, and every sub-stream produced by `nanocodec extract
# --max-layer M`, must decode bit-exactly to the encoder's reconstruction of
# the kept frames in nanocodec's own decoder and in every standard decoder:
# JM and ffmpeg (H.264), HM and ffmpeg (HEVC), aomdec, dav1d and ffmpeg
# (AV1). Decoders that can select the operating point themselves
# (HM -t, dav1d and aomdec --oppoint) must also produce the same frames
# from the full stream.
#
# Usage: tools/ci/temporal_layers_conformance.sh [codec ...]   (default: all
# codecs with layered support). Needs the pinned decoders from
# tools/anchors/build_anchors.sh and a release build of nanocodec.

set -euo pipefail

REPO=$(cd "$(dirname "$0")/../.." && pwd)
ANCHORS=${NC_ANCHORS:-$HOME/nanocodec-data/anchors/$(uname -m)}/bin
NANOCODEC=${NANOCODEC:-$REPO/target/release/nanocodec}
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

CODECS=("$@")
((${#CODECS[@]})) || CODECS=(h264 hevc av1)

# width height frames intra_period
SHAPES=(
  "352 288 23 11"
  "200 120 13 6"
  "128 96 45 300"     # long GOP: H.264 frame_num wraps
  "64 64 262 300"     # HEVC POC LSB wrap (256)
)

md5() { md5sum <"$1" | cut -d' ' -f1; }

# The temporal layer of frame `i` (no requested keys): the position counts
# from the last periodic key; L1T2 is T0 T1, L1T3 is T0 T2 T1 T2.
layer_of() {
  local i=$1 period=$2 layers=$3
  local pos=$(((i % period) % (1 << (layers - 1))))
  if ((pos == 0)); then echo 0
  elif ((layers == 2)); then echo 1
  elif ((pos == 2)); then echo 1
  else echo 2
  fi
}

# Write the frames of $1 (w h frames period layers max) kept at max layer.
expected() {
  local recon=$1 w=$2 h=$3 frames=$4 period=$5 layers=$6 max=$7 out=$8
  local size=$((w * h * 3 / 2))
  : >"$out"
  for ((i = 0; i < frames; i++)); do
    if (($(layer_of "$i" "$period" "$layers") <= max)); then
      dd if="$recon" bs="$size" skip="$i" count=1 status=none >>"$out"
    fi
  done
}

# Decode $2 (codec $1) with every standard decoder and nanocodec into
# $WORK/<decoder>.yuv; prints the decoder names.
decode_all() {
  local codec=$1 stream=$2
  "$NANOCODEC" decode --codec "$codec" --input "$stream" --output "$WORK/own.yuv"
  case $codec in
    h264)
      (cd "$WORK" && "$ANCHORS/ldecod" -i "$stream" -o "$WORK/jm.yuv" >/dev/null)
      ffmpeg -v error -y -xerror -err_detect explode -f h264 -i "$stream" -f rawvideo \
        -pix_fmt yuv420p "$WORK/ffmpeg.yuv"
      echo own jm ffmpeg
      ;;
    hevc)
      "$ANCHORS/TAppDecoder" -b "$stream" -o "$WORK/hm.yuv" -d 8 >/dev/null
      ffmpeg -v error -y -xerror -err_detect explode -f hevc -i "$stream" -f rawvideo \
        -pix_fmt yuv420p "$WORK/ffmpeg.yuv"
      echo own hm ffmpeg
      ;;
    av1)
      "$ANCHORS/aomdec" --rawvideo --i420 -o "$WORK/aomdec.yuv" "$stream"
      "$ANCHORS/dav1d" -q -i "$stream" -o "$WORK/dav1d.yuv"
      # Extracted streams keep their timestamps: no frame duplication for gaps.
      ffmpeg -v error -y -xerror -c:v libdav1d -i "$stream" -fps_mode passthrough \
        -f rawvideo -pix_fmt yuv420p "$WORK/ffmpeg.yuv"
      echo own aomdec dav1d ffmpeg
      ;;
  esac
}

# Decoders that select operating point $3 (of $4 layers) from the FULL
# stream $2 themselves; prints the names of the outputs written.
decode_operating_point() {
  local codec=$1 stream=$2 max=$3 layers=$4
  case $codec in
    hevc)
      "$ANCHORS/TAppDecoder" -b "$stream" -o "$WORK/hm_t.yuv" -d 8 -t "$max" >/dev/null
      echo hm_t
      ;;
    av1)
      local op=$((layers - 1 - max))
      "$ANCHORS/dav1d" -q --oppoint "$op" -i "$stream" -o "$WORK/dav1d_op.yuv"
      "$ANCHORS/aomdec" --rawvideo --i420 --oppoint="$op" -o "$WORK/aomdec_op.yuv" "$stream"
      echo dav1d_op aomdec_op
      ;;
  esac
}

failures=0
for codec in "${CODECS[@]}"; do
  case $codec in h264) q=30 ext=264 ;; hevc) q=30 ext=hevc ;; av1) q=120 ext=ivf ;; esac
  for layers in 2 3; do
    for shape in "${SHAPES[@]}"; do
      read -r w h frames period <<<"$shape"
      src=$WORK/src.yuv stream=$WORK/full.$ext recon=$WORK/recon.yuv
      ffmpeg -v error -y -f lavfi \
        -i "testsrc2=s=${w}x${h}:r=30,scroll=horizontal=0.013:vertical=0.007,noise=alls=12:allf=t" \
        -frames:v "$frames" -pix_fmt yuv420p -f rawvideo "$src"
      "$NANOCODEC" encode --codec "$codec" --input "$src" --width "$w" --height "$h" --fps 30 \
        --qp "$q" --frames "$frames" --intra-period "$period" --temporal-layers "$layers" \
        --output "$stream" --recon "$recon"
      for ((max = layers - 1; max >= 0; max--)); do
        sub=$WORK/sub.$ext
        "$NANOCODEC" extract --codec "$codec" --temporal-layers "$layers" --max-layer "$max" \
          --input "$stream" --output "$sub"
        expected "$recon" "$w" "$h" "$frames" "$period" "$layers" "$max" "$WORK/want.yuv"
        want=$(md5 "$WORK/want.yuv")
        status=PASS
        for dec in $(decode_all "$codec" "$sub") \
          $(decode_operating_point "$codec" "$stream" "$max" "$layers"); do
          [[ $(md5 "$WORK/$dec.yuv") == "$want" ]] || status="FAIL($dec)"
        done
        [[ $status == PASS ]] || failures=$((failures + 1))
        printf '%-4s L1T%s %-8s ip%-3s max T%s %7d bytes  %s\n' "$codec" "$layers" "${w}x${h}" \
          "$period" "$max" "$(stat -c%s "$sub")" "$status"
      done
    done
  done
done

if ((failures)); then
  echo "temporal layer conformance: $failures failure(s)"
  exit 1
fi
echo "temporal layer conformance: all operating points bit-exact"
