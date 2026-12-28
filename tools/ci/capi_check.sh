#!/usr/bin/env bash
# C API check: build libnanocodec, compile crates/nc-capi/examples/encode.c
# against include/nanocodec.h, and require its output to be byte-identical
# with the CLI's for the same input and settings (NV12 and I420 input, fixed
# QP and CBR, every codec the C API has: H.264, HEVC, AV1, VP9); then decode
# it with ffmpeg as a smoke test. Also
# build and run examples/roundtrip.c (the usage site's encode and decode loop)
# for every codec the C API has, and tests/panic_boundary.c: a panic inside
# the library returns NC_ERROR_INTERNAL instead of aborting the caller, and
# tests/argument_bounds.c: lengths no allocation can hold are rejected, and
# tests/decode_limits.c: a packet beyond a decoder's limits is refused,
# tests/packet_facts.c: what the packet parser says of a stream,
# tests/unshown.c: one picture fetched past packets not shown,
# tests/scaler.c: a region of a decoded picture at a wanted size, and
# tests/delayed.c: streams with a frame of delay, whose pictures the C API's decoder
# must show in order, one interval after capture, and as ffmpeg decodes them. The
# library is built as shipped, in the `capi` profile (it unwinds), plus the
# `panic-probe` feature that exports the deliberate panic.
#
#   tools/ci/capi_check.sh        (uses $CARGO_TARGET_DIR or target/)

set -euo pipefail

REPO=$(cd "$(dirname "$0")/../.." && pwd)
cd "$REPO"
export PATH="$HOME/.cargo/bin:$PATH"
TARGET=${CARGO_TARGET_DIR:-$REPO/target}
WORK=$(mktemp -d "${TMPDIR:-/tmp}/nanocodec-capi-check-XXXXXX")
trap 'rm -rf "$WORK"' EXIT

cargo build --profile capi --quiet -p nanocodec-capi --features panic-probe
cargo build --release --quiet -p nanocodec-cli
for program in examples/encode examples/roundtrip tests/panic_boundary tests/argument_bounds \
  tests/delayed tests/decode_limits tests/packet_facts tests/unshown tests/scaler; do
  cc -std=c99 -Wall -Wextra -Werror -I crates/nc-capi/include "crates/nc-capi/$program.c" \
    "$TARGET/capi/libnanocodec.a" -lpthread -ldl -lm -o "$WORK/$(basename "$program")"
done

W=202 H=98 FRAMES=10
ffmpeg -v error -y -f lavfi -i "testsrc2=s=${W}x${H}:r=30,scroll=horizontal=0.01" \
  -frames:v "$FRAMES" -pix_fmt yuv420p -f rawvideo "$WORK/in.i420"
ffmpeg -v error -y -f rawvideo -pix_fmt yuv420p -s "${W}x${H}" -i "$WORK/in.i420" \
  -pix_fmt nv12 -f rawvideo "$WORK/in.nv12"
{
  echo "# timestamp format v2"
  for ((i = 0; i < FRAMES; i++)); do
    us=$((i * 1000000 / 30))
    printf '%d.%03d\n' $((us / 1000)) $((us % 1000))
  done
} >"$WORK/ts.txt"

# The payload of an IVF file: frame payloads back to back.
ivf_payload() {
  python3 -I -c '
import sys
data = open(sys.argv[1], "rb").read()
pos, out = 32, bytearray()
while pos < len(data):
    size = int.from_bytes(data[pos:pos + 4], "little")
    out += data[pos + 12:pos + 12 + size]
    pos += 12 + size
sys.stdout.buffer.write(out)' "$1"
}

failures=0
for codec in h264 hevc av1 vp9; do
  for format in nv12 i420; do
    for setting in "0 0" "200 0" "0 1" "200 1"; do
      read -r kbps delay <<<"$setting"
      rate=(--qp 32)
      [[ $codec == av1 || $codec == vp9 ]] && rate=(--qp 180)
      [[ $kbps != 0 ]] && rate=(--bitrate "$kbps")
      "$WORK/encode" "$codec" "$format" "$W" "$H" "$FRAMES" "$kbps" "$WORK/in.$format" "$WORK/capi.out" "$delay"
      "$TARGET/release/nanocodec" encode --codec "$codec" --input "$WORK/in.$format" \
        --input-format "$format" --width "$W" --height "$H" --fps 30 --frames "$FRAMES" \
        --intra-period 300 "${rate[@]}" --timestamps "$WORK/ts.txt" --timing nominal \
        --param "structure.delay_frames=$delay" \
        --output "$WORK/cli.out" >/dev/null
      # Raw VP9 frames have no ffmpeg demuxer: its smoke decode reads the
      # CLI's IVF, byte-identical in payload.
      if [[ $codec == av1 ]]; then
        ivf_payload "$WORK/cli.out" >"$WORK/cli.payload"
        demux=(-f obu -i "$WORK/capi.out")
      elif [[ $codec == vp9 ]]; then
        ivf_payload "$WORK/cli.out" >"$WORK/cli.payload"
        demux=(-i "$WORK/cli.out")
      else
        cp "$WORK/cli.out" "$WORK/cli.payload"
        demux=(-f "$codec" -i "$WORK/capi.out")
      fi
      status=PASS
      cmp -s "$WORK/capi.out" "$WORK/cli.payload" || status="FAIL(differs from CLI)"
      ffmpeg -v error -xerror "${demux[@]}" -f null - || status="FAIL(ffmpeg)"
      [[ $status == PASS ]] || failures=$((failures + 1))
      printf '%-5s %-5s %4s kbps  delay %s  %s\n' "$codec" "$format" "$kbps" "$delay" "$status"
    done
  done
done
for codec in h264 hevc av1 vp9; do
  if result=$("$WORK/roundtrip" "$codec"); then status=PASS; else status=FAIL; failures=$((failures + 1)); fi
  printf '%-5s roundtrip  %s  %s\n' "$codec" "$status" "$result"
  if result=$("$WORK/roundtrip" "$codec" rtp); then status=PASS; else status=FAIL; failures=$((failures + 1)); fi
  printf '%-5s roundtrip over RTP  %s  %s\n' "$codec" "$status" "$result"
done
# The pictures of a stream with a frame of delay, as shown and as ffmpeg decodes them.
for codec in h264 hevc av1 vp9; do
  demux=(-f "$codec")
  [[ $codec == av1 || $codec == vp9 ]] && demux=(-f ivf)
  for test in plain layers still keys drops resize refresh feedback spatial; do
    links="direct rtp shuffled loss"
    # A sweep repairs what a decoder shows wrong; ours freezes instead.
    [[ $test == refresh ]] && links="direct rtp shuffled"
    # Without intra refresh, with or without a delay (docs/handoff/vp9-av2.md).
    [[ $test == refresh && $codec == vp9 ]] && continue
    [[ $test == feedback ]] && links="direct lost40 lost41 lost42 lost43"
    [[ $test == spatial && $codec != av1 && $codec != vp9 ]] && continue
    for link in $links; do
      status=PASS
      result=$("$WORK/delayed" "$codec" "$test" "$link" "$WORK/delayed.out" "$WORK/shown.yuv") || status=FAIL
      # ffmpeg gives the picture of each layer of a VP9 unit.
      if [[ $link != los* && ! ($test == spatial && $codec == vp9) ]]; then
        ffmpeg -v error -xerror "${demux[@]}" -i "$WORK/delayed.out" -noautoscale -fps_mode passthrough \
          -f rawvideo -pix_fmt yuv420p - | cmp -s - "$WORK/shown.yuv" || status="FAIL(differs from ffmpeg)"
      fi
      [[ $status == PASS ]] || failures=$((failures + 1))
      printf '%-5s delayed %-8s %-8s  %s  %s\n' "$codec" "$test" "$link" "$status" "$result"
    done
  done
done
if result=$("$WORK/panic_boundary"); then status=PASS; else status=FAIL; failures=$((failures + 1)); fi
printf 'panic boundary  %s  %s\n' "$status" "$result"
if result=$("$WORK/argument_bounds"); then status=PASS; else status=FAIL; failures=$((failures + 1)); fi
printf 'argument bounds  %s  %s\n' "$status" "$result"
for codec in h264 hevc av1 vp9; do
  if result=$("$WORK/decode_limits" "$codec"); then status=PASS; else status=FAIL; failures=$((failures + 1)); fi
  printf '%-5s decode limits  %s  %s\n' "$codec" "$status" "$result"
  if result=$("$WORK/packet_facts" "$codec"); then status=PASS; else status=FAIL; failures=$((failures + 1)); fi
  printf '%-5s packet facts  %s  %s\n' "$codec" "$status" "$result"
  if result=$("$WORK/unshown" "$codec"); then status=PASS; else status=FAIL; failures=$((failures + 1)); fi
  printf '%-5s unshown packets  %s  %s\n' "$codec" "$status" "$result"
  if result=$("$WORK/scaler" "$codec"); then status=PASS; else status=FAIL; failures=$((failures + 1)); fi
  printf '%-5s scaler  %s  %s\n' "$codec" "$status" "$result"
done
if ((failures)); then
  echo "capi check: $failures failure(s)"
  exit 1
fi
echo "capi check: the C API reproduces the CLI's streams; the round trip decodes; a panic returns an error"
