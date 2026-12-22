#!/usr/bin/env bash
# Conformance of the opt-in deployment features (docs/handoff/realuse.md):
# colour signalling (H.264/HEVC VUI, AV1 color_config), frame timing
# (VUI / timing_info, camera timestamps with variable frame rate),
# encoder-side frame dropping at an unreachable target, a cut coded as an
# inter frame and a requested key at the cut, intra refresh, loss recovery (key frame, or long-term reference
# where the codec supports it) and mid-stream rate and resolution changes.
#
# For every codec and setting: the stream must decode bit-exactly against
# the encoder's reconstruction with every standard decoder (JM + ffmpeg,
# HM + ffmpeg, VVdeC + ffmpeg, aomdec + dav1d + ffmpeg, vpxdec + ffmpeg,
# avmdec + dav2d) and with our own decoder; ffprobe must report the
# signalled colour description, and AV1 IVF packets must carry the input
# timestamps. VP9 and AV2 run the settings they support (no intra refresh,
# which their decoders cannot recover by; no colour description cases).
#
# Usage: tools/ci/realuse_conformance.sh [codec ...]   (default: all).
#
# Two kinds of failure, told apart by the exit status and the last line
# ("realuse conformance: mismatches=N expectations=M"): a stream mismatch
# (MISMATCH: a decoder's output differs from the reconstruction) exits 1; an
# expectation failure alone (FAIL: a frame type, key position, drop count or
# disposable frame not as expected while every decoder is bit-exact) exits
# EXPECTATIONS_STATUS. land.sh --verify reverts on the first and lists the
# second for fixing forward (realuse_check). Any other non-zero exit (the
# script itself stopped) counts as a mismatch there.
# Needs the pinned decoders from tools/anchors/build_anchors.sh and a release
# build of nanocodec (cargo build --release -p nanocodec-cli).

set -euo pipefail

#: Exit status when every stream decodes bit-exactly but an expectation failed
#: (tools/dev/land.sh REALUSE_EXPECTATIONS_STATUS).
EXPECTATIONS_STATUS=3

REPO=$(cd "$(dirname "$0")/../.." && pwd)
ANCHORS=${NC_ANCHORS:-$HOME/nanocodec-data/anchors/$(uname -m)}/bin
NANOCODEC=${NANOCODEC:-$REPO/target/release/nanocodec}
WORK=$(mktemp -d "${TMPDIR:-/tmp}/nanocodec-realuse-conformance-XXXXXX")
trap 'rm -rf "$WORK"' EXIT

# 202x98 is not a block multiple in any codec, so cropping is exercised too.
W=202 H=98 FRAMES=24 PERIOD=12

# Colour settings: nanocodec flags | expected ffprobe "range,primaries,transfer,space".
COLOUR_CASES=(
  "--colour bt709 --range full|pc,bt709,bt709,bt709"
  "--colour bt601|tv,smpte170m,smpte170m,smpte170m"
  "--colour bt601-625 --range limited|tv,bt470bg,smpte170m,bt470bg"
  "--range full|pc,unknown,unknown,unknown"
)

# Timing settings (flags; files are relative to $WORK). The timestamps
# simulate a 30 fps camera that drops two frames in every ten (ts.txt) and
# one switching from 30 to 15 fps (ts-rate.txt).
TIMING_CASES=(
  "--timing constant"
  "--timing variable"
  "--timestamps $WORK/ts.txt --bitrate 300"
  "--timestamps $WORK/ts-rate.txt --bitrate 300"
)

# Frame dropping: a target far below the maximum-quantizer rate, so frames
# must be dropped (checked in the rate log), flat and layered. KBPS is the
# codec's DROP_KBPS: AV2's inter frames at its maximum quantizer are 22-37
# bytes on this source, under 8 kbps's 33-byte drain per frame, so at 8 kbps
# nothing needs dropping (2026-11-27); 4 kbps drops 9-10 of 24. VVC likewise
# since the learned size model (2026-12-10): at 8 kbps it codes every inter
# as a held near-repeat of 15-22 bytes, under the 33-byte drain, so nothing
# needs dropping; at 4 kbps the flat case drops 2 of 24.
# HEVC likewise since chroma.policy 2 (2026-12-22): at 8 kbps its queue falls
# by about 130 bits a frame at the maximum quantizer, so nothing needs
# dropping; at 4 kbps it drops 6-14 of 24.
DROP_CASES=(
  "--bitrate KBPS --frame-drop"
  "--bitrate KBPS --peak-bitrate KBPS --frame-drop"
  "--bitrate KBPS --peak-bitrate KBPS --frame-drop --temporal-layers 2"
  "--bitrate KBPS --peak-bitrate KBPS --frame-drop --temporal-layers 3"
)
declare -A DROP_KBPS=([av2]=4 [vvc]=4 [hevc]=4)

# Scene cuts: the source cuts to different content at CUT_AT. Without a
# request the cut is coded as an inter frame (the scene-cut detector is
# retired); a key requested there lands there (flat and layered). Each
# case: flags|the frames that must be keys.
CUT_AT=14
SCENE_CASES=(
  "--bitrate 400|0 "
  "--bitrate 400 --temporal-layers 3|0 "
  "--keyframe $CUT_AT --bitrate 400|0 $CUT_AT "
  "--keyframe $CUT_AT --bitrate 400 --temporal-layers 3|0 $CUT_AT "
)

# Intra refresh instead of periodic keys, at fixed QP and under rate
# control (recovery itself is tested in each decoder's unit tests); period 7
# puts range edges inside superblocks (HEVC splits nodes there). With fixed
# temporal layers the sweep runs on the base layer (an explicit layer count
# is fixed, and the stream must carry it: some access unit above layer 0);
# with a long-term reference a recovery frame restarts it. AV1 refuses intra
# refresh beside a long-term reference (its frame ids: a receiver that lost a
# frame refuses a sweep frame's reference id, so no sweep could repair it;
# 2026-12-11): there the LTR case must be refused (its loss recovery without
# refresh is the LOSS_CASES' LTR cases).
REFRESH_CASES=(
  "--intra-refresh 4"
  "--intra-refresh 3 --bitrate 300"
  "--intra-refresh 7"
  "--intra-refresh 8 --temporal-layers 3"
  "--intra-refresh 6 --temporal-layers 2 --bitrate 300"
  "--intra-refresh 6 --scalability L1T3 --bitrate 300"
  "--intra-refresh 6 --ltr-interval 4 --simulate-loss 9 --bitrate 300"
)

# Mid-stream reconfiguration: rate changes (target, peak, buffer) at given
# frames; the rate log's target_bps must show each new target at its frame.
# The column is found by its header name: the log's columns are the rate
# controller's trace (rate_trace::CSV_HEADER), and their order is not fixed (until
# 2026-12-07 the legacy log had target_bps in column 10, where qp now is).
RECONFIG_CASES=(
  "--bitrate 300 --rate-change 8:150 --rate-change 16:600:1200:250|8:150000 16:600000"
  "--bitrate 300 --temporal-layers 3 --rate-change 5:900|5:900000"
)

# Resolution changes (--resize FRAME:WxH): a key frame with new parameter
# sets or sequence header at each switch; the source changes size there
# (resize.yuv: 10 frames at W x H, 8 at the RESIZE_TO size, 6 at W x H).
RESIZE_TO=128x72
RESIZE_FLAGS="--resize 10:$RESIZE_TO --resize 18:${W}x$H"
RESIZE_CASES=(
  "--bitrate 300 $RESIZE_FLAGS"
  "$RESIZE_FLAGS"
  "--bitrate 300 --temporal-layers 3 $RESIZE_FLAGS"
  "--bitrate 300 --ltr-interval 4 $RESIZE_FLAGS"
)

# Loss recovery: the frame given to --simulate-loss is reported lost and
# left out of the stream and the reconstruction; every decoder must decode
# the rest exactly, the reconstruction must hold one frame fewer, the rate log
# must show the lost frame coded, and the frame after the loss must be of the
# given type. Without a long-term reference a lost REFERENCE frame is repaired
# by a key frame in every codec, flat or with the Default's chosen structure
# (one expectation for all six since 2026-12-10: H.264's Default had coded this
# source gated L1T3 with frame 9 a disposable top-layer picture, so its Inter
# there was incidental; the learned structure choice codes it flat). Inter
# recovery needs a long-term reference (--ltr-interval, the LTR cases) or a
# disposable lost frame (the fixed-L1T2 case, below). A "disposable" lost frame
# is one no frame references: its loss needs no repair, so the reconstruction
# must equal the uninterrupted one without that frame. With a long-term
# reference the recovery frame is an inter frame. With two
# fixed temporal layers frame 10 is a T0 frame (recovered from the LTR
# marked at frame 8) and frame 9 a T1 frame, whose loss needs no recovery
# at all (an explicit count is coded exactly since 2026-12-05). With three
# fixed layers frame 10 is a T1 frame, also recovered from the LTR.
LOST=9
L1T2="--temporal-layers 2"
L1T3="--temporal-layers 3"
LOSS_CASES=(
  "all|--temporal-layers 1 --simulate-loss $LOST --bitrate 300|Key"
  "all|--simulate-loss $LOST --bitrate 300|Key"
  "all|--ltr-interval 4 --simulate-loss $LOST --bitrate 300|Inter"
  "all|$L1T2 --ltr-interval 4 --simulate-loss 10 --bitrate 300|Inter"
  "all|$L1T3 --ltr-interval 4 --simulate-loss 10 --bitrate 300|Inter"
  "all|$L1T2 --simulate-loss $LOST --bitrate 300|Inter|disposable"
)

# Second reference (refs.second, engine second_reference.rs): the last
# high-quality frame as a second reference, chosen per block; H.264 only so
# far. Fixed QP and rate control (cadence base frames refresh it), on the
# scene-cut source, with and without a key requested at the cut.
SECOND_REF_CODECS=" h264 "
SECOND_REF_CASES=(
  "--param refs.second=1"
  "--param refs.second=1 --bitrate 300"
  "--param refs.second=1 --param refs.second_full=1 --bitrate 300"
  "--param refs.second=1 --keyframe $CUT_AT --bitrate 400"
)

md5() { md5sum <"$1" | cut -d' ' -f1; }

{
  echo "# timestamp format v2"
  for ((i = 0, t = 0; i < FRAMES; i++)); do
    echo "$((t / 1000)).$(printf '%03d' $((t % 1000)))"
    t=$((t + (i % 10 == 9 ? 100000 : 33333)))
  done
} >"$WORK/ts.txt"
# A camera switching from 30 to 15 fps at frame 12 (a frame-rate change).
{
  echo "# timestamp format v2"
  for ((i = 0, t = 0; i < FRAMES; i++)); do
    echo "$((t / 1000)).$(printf '%03d' $((t % 1000)))"
    t=$((t + (i < 12 ? 33333 : 66667)))
  done
} >"$WORK/ts-rate.txt"

ffmpeg -v error -y -f lavfi \
  -i "testsrc2=s=${W}x${H}:r=30,scroll=horizontal=0.013:vertical=0.007,noise=alls=12:allf=t" \
  -frames:v "$FRAMES" -pix_fmt yuv420p -f rawvideo "$WORK/src.yuv"
# Scene-cut source: a slowly scrolling pattern, then colour bars.
ffmpeg -v error -y -f lavfi \
  -i "testsrc2=s=${W}x${H}:r=30,scroll=horizontal=0.004,noise=alls=2:allf=t" \
  -f lavfi -i "smptebars=s=${W}x${H}:r=30,noise=alls=2:allf=t" \
  -filter_complex "[0]trim=end_frame=$CUT_AT[a];[1]trim=end_frame=$((FRAMES - CUT_AT))[b];[a][b]concat" \
  -pix_fmt yuv420p -f rawvideo "$WORK/cut.yuv"

# Resolution-change source (RESIZE_CASES).
for part in "${W}x$H:10" "$RESIZE_TO:8" "${W}x$H:6"; do
  ffmpeg -v error -y -f lavfi -i "testsrc2=s=${part%%:*}:r=30,noise=alls=8:allf=t" \
    -frames:v "${part##*:}" -pix_fmt yuv420p -f rawvideo -
done >"$WORK/resize.yuv"

# JM decode of H.264 stream $1 into $2. The pinned JM cannot change picture
# size mid-stream (it misdecodes x264 streams with a size change too), so a
# stream whose SPS changes (JM_SPLIT=1, the --resize cases) is decoded per
# coded video sequence: split before every SPS (each starts an IDR access
# unit that depends on nothing before it) and concatenated.
jm_decode() {
  local stream=$1 out=$2
  if [[ ${JM_SPLIT:-0} != 1 ]]; then
    (cd "$WORK" && "$ANCHORS/ldecod" -i "$stream" -o "$out" >/dev/null)
    return
  fi
  rm -f "$WORK"/cvs-*.264 "$out"
  python3 - "$stream" "$WORK/cvs" <<'PY' || return
import re, sys
data = open(sys.argv[1], "rb").read()
starts = [m.start() for m in re.finditer(b"\x00\x00\x00\x01", data) if data[m.start() + 4] & 0x1F == 7]
for n, (a, b) in enumerate(zip(starts, starts[1:] + [len(data)])):
    open(f"{sys.argv[2]}-{n:03d}.264", "wb").write(data[a:b])
PY
  for part in "$WORK"/cvs-*.264; do
    rm -f "$WORK/jm-part.yuv"
    (cd "$WORK" && "$ANCHORS/ldecod" -i "$part" -o "$WORK/jm-part.yuv" >/dev/null) || return
    cat "$WORK/jm-part.yuv" >>"$out" || return
  done
}

# The standard decoders of codec $1, each writing $WORK/<name>.yuv (decode_with).
decoders_for() {
  case $1 in
    h264) echo jm ffmpeg ;; hevc) echo hm ffmpeg ;; vvc) echo vvdec ffmpeg ;;
    av1) echo aomdec dav1d ffmpeg ;; vp9) echo vpxdec ffmpeg ;; av2) echo avmdec dav2d ;;
  esac
}

# Decode stream $3 (codec $2) with standard decoder $1 into $WORK/$1.yuv; the status is the
# decoder's (every command checked: callers run it under `if`, where errexit is off).
# ffmpeg writes its native pixel format, so a full-range stream is not range-converted,
# and passes frames through without duplicating any to fill timestamp gaps.
decode_with() {
  local dec=$1 codec=$2 stream=$3 out=$WORK/$1.yuv
  local ffmpeg_in=(-f "$codec")
  case $codec in vvc) ffmpeg_in=(-f vvc -c:v vvc) ;; vp9) ffmpeg_in=(-c:v vp9) ;; esac
  case $dec in
    jm) jm_decode "$stream" "$out" ;;
    hm) "$ANCHORS/TAppDecoder" -b "$stream" -o "$out" -d 8 >/dev/null ;;
    vvdec) "$ANCHORS/vvdecapp" -v 0 -t 1 -b "$stream" -o "$out" ;;
    aomdec) "$ANCHORS/aomdec" --rawvideo --i420 -o "$out" "$stream" ;;
    dav1d) "$ANCHORS/dav1d" -q -i "$stream" -o "$out" ;;
    vpxdec) "$ANCHORS/vpxdec" --rawvideo --i420 -o "$out" "$stream" ;;
    avmdec) "$ANCHORS/avmdec" --rawvideo -o "$out" "$stream" >/dev/null 2>&1 ;;
    dav2d)
      # dav2d ignores the conformance window: crop its coded-size frames.
      rm -f "$WORK/dav2d-coded.yuv"
      "$ANCHORS/dav2d" -q -i "$stream" -o "$WORK/dav2d-coded.yuv" --muxer yuv &&
        crop_coded "$WORK/dav2d-coded.yuv" "$out" ;;
    ffmpeg)
      if [[ $codec == av1 ]]; then
        ffmpeg -v error -y -xerror -c:v libdav1d -i "$stream" -noautoscale -fps_mode passthrough \
          -f rawvideo "$out"
      else
        ffmpeg -v error -y -xerror -err_detect explode "${ffmpeg_in[@]}" -i "$stream" -noautoscale \
          -fps_mode passthrough -f rawvideo "$out"
      fi ;;
  esac
}

# Crop the coded-size (whole 8x8 blocks) I420 frames of $1 to their visible
# size in $2: W x H, or per segment from FRAME_SIZES ("count:WxH ...", the
# resize cases) when set.
crop_coded() {
  python3 - "$1" "$2" "${FRAME_SIZES:-0:${W}x$H}" <<'PY'
import itertools, sys
src, dst, plan = sys.argv[1], sys.argv[2], sys.argv[3].split()
data = open(src, "rb").read()
def sizes():
    # Lazily: count 0 (the last segment, "until the end") repeats without a bound; a
    # list of 2**30 sizes took 8 GB and 11 s per decode (2026-12-05).
    for segment in plan:
        count, size = segment.split(":")
        w, h = map(int, size.split("x"))
        yield from itertools.repeat((w, h), int(count)) if int(count) else itertools.repeat((w, h))
out, base = bytearray(), 0
for w, h in sizes():
    if base >= len(data):
        break
    cw, ch = -(-w // 8) * 8, -(-h // 8) * 8
    if base + cw * ch * 3 // 2 > len(data):
        sys.exit(f"dav2d output ends inside a {cw}x{ch} coded frame")
    for pw, ph, pcw, off in ((w, h, cw, 0), (w // 2, h // 2, cw // 2, cw * ch),
                             (w // 2, h // 2, cw // 2, cw * ch * 5 // 4)):
        for y in range(ph):
            row = base + off + y * pcw
            out += data[row:row + pw]
    base += cw * ch * 3 // 2
if base != len(data):
    sys.exit(f"dav2d output has {len(data) - base} bytes past the frame-size plan")
open(dst, "wb").write(out)
PY
}

# VVdeC (as VTM) withholds the output of the first GDR picture's recovering pictures
# (18ce67ee9: our VVC intra refresh starts each sweep with a GDR picture), so for
# decoder $1 on a stream $2 with a GDR picture, its frames $4 may be the
# reconstruction's $3 with one contiguous run left out, as the conformance gate
# allows (nceval.conformance.withheld_sweep, has_gdr_picture).
withheld_sweep_ok() {
  [[ $1 == vvdec ]] || return 1
  python3 - "$2" "$3" "$4" "$W" "$H" "$REPO/eval" <<'PY'
import hashlib, sys
from pathlib import Path
sys.path.insert(0, sys.argv[6])
from nceval.codecs import Codec
from nceval.conformance import has_gdr_picture, withheld_sweep
stream, recon, got, w, h = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4]), int(sys.argv[5])
size = w * h * 3 // 2
def frames(path):
    data = Path(path).read_bytes()
    return [hashlib.md5(data[i:i + size]).hexdigest() for i in range(0, len(data), size)]
ok = has_gdr_picture(Path(stream), Codec.VVC) and withheld_sweep(frames(recon), frames(got))
sys.exit(0 if ok else 1)
PY
}

# Where the stream of codec $1 is written.
stream_path() {
  case $1 in
    h264) echo "$WORK/out.264" ;; hevc) echo "$WORK/out.hevc" ;; vvc) echo "$WORK/out.266" ;;
    av1 | vp9 | av2) echo "$WORK/out.ivf" ;;
  esac
}

# Encode codec $1 into stream $2 and reconstruction $3 with "${@:4}" as extra flags.
encode() {
  local codec=$1 stream=$2 recon=$3 q
  shift 3
  case $codec in h264) q=30 ;; hevc | vvc) q=32 ;; av1 | vp9) q=120 ;; av2) q=140 ;; esac
  "$NANOCODEC" encode --codec "$codec" --input "${SRC:-$WORK/src.yuv}" --width "$W" --height "$H" \
    --fps 30 --qp "$q" --frames "$FRAMES" --intra-period "$PERIOD" "$@" \
    --output "$stream" --recon "$recon"
}

# Whether reconstruction $2 is reconstruction $1 with frame $3 (from 0) left out.
is_without_frame() {
  python3 - "$1" "$2" "$3" "$((W * H * 3 / 2))" <<'PY'
import sys
full, lossy = open(sys.argv[1], "rb").read(), open(sys.argv[2], "rb").read()
frame, size = int(sys.argv[3]), int(sys.argv[4])
sys.exit(0 if full[:frame * size] + full[(frame + 1) * size:] == lossy else 1)
PY
}

# Encode with "$@" as extra flags, then check every decoder against the
# reconstruction; prints the status: PASS, or MISMATCH(...) for a decoder whose output
# differs or any command (the encoder, a decoder, a hash) that failed. Every output (stream,
# reconstruction, rate log, decoded frames) is removed first, so no case reads another's.
# Callers capture its stdout as the verdict, so every command's own stdout goes to stderr
# (a decoder's diagnostic once became the verdict, counted as an expectation: review
# 2026-12-05).
encode_and_check() {
  local codec=$1
  shift
  local stream want got status=PASS code dec
  stream=$(stream_path "$codec")
  rm -f "$stream" "$WORK/recon.yuv" "$WORK/rate.csv" "$WORK/own.yuv"
  encode "$codec" "$stream" "$WORK/recon.yuv" "$@" >&2 || { echo "MISMATCH(encoder exit $?)"; return; }
  want=$(md5 "$WORK/recon.yuv") || { echo "MISMATCH(no reconstruction)"; return; }
  for dec in $(decoders_for "$codec"); do
    rm -f "$WORK/$dec.yuv"
    code=0
    decode_with "$dec" "$codec" "$stream" >&2 || code=$?
    if ((code != 0)); then
      status="MISMATCH($dec exit $code)"
    elif ! got=$(md5 "$WORK/$dec.yuv"); then
      status="MISMATCH($dec wrote nothing)"
    elif [[ $got != "$want" ]] && ! withheld_sweep_ok "$dec" "$stream" \
      "$WORK/recon.yuv" "$WORK/$dec.yuv" >&2; then
      status="MISMATCH($dec)"
    fi
  done
  code=0
  "$NANOCODEC" decode --codec "$codec" --input "$stream" --output "$WORK/own.yuv" >&2 || code=$?
  if ((code != 0)); then
    status="MISMATCH(own exit $code)"
  elif ! got=$(md5 "$WORK/own.yuv"); then
    status="MISMATCH(own wrote nothing)"
  elif [[ $got != "$want" ]]; then
    status="MISMATCH(own)"
  fi
  echo "$status"
}

CODECS=("$@")
((${#CODECS[@]})) || CODECS=(h264 hevc vvc av1 vp9 av2)

mismatches=0 expectations=0
# Count a case's status: PASS, MISMATCH(...) (a stream mismatch) or FAIL(...) (an
# expectation); anything else (a stray line in the verdict) is counted as a mismatch.
tally() {
  case $1 in
    PASS) ;;
    FAIL\(*\)) [[ $1 != *$'\n'* ]] && expectations=$((expectations + 1)) || mismatches=$((mismatches + 1)) ;;
    *) mismatches=$((mismatches + 1)) ;;
  esac
}
for codec in "${CODECS[@]}"; do
  stream=$(stream_path "$codec")
  # AV2 has no colour signalling yet, and VP9's color_config codes the
  # matrix and range only (no primaries or transfer for ffprobe to
  # report); neither recovers by intra refresh.
  # Their encoder refuses --timing variable (the IVF container holds the time base): until
  # 2026-12-05 the unchecked failure decoded the previous case's files and passed.
  colour_cases=("${COLOUR_CASES[@]}") refresh_cases=("${REFRESH_CASES[@]}")
  timing_cases=("${TIMING_CASES[@]}")
  if [[ $codec == av2 || $codec == vp9 ]]; then
    colour_cases=() refresh_cases=() timing_cases=("${TIMING_CASES[@]/--timing variable/}")
  fi
  for entry in "${colour_cases[@]}"; do
    flags=${entry%%|*} expected=${entry##*|}
    # shellcheck disable=SC2086 # flags are intentionally word-split
    status=$(encode_and_check "$codec" $flags)
    got=$(ffprobe -v error -select_streams v:0 \
      -show_entries stream=color_range,color_primaries,color_transfer,color_space \
      -of csv=p=0 "$stream" | head -1)
    [[ $status != PASS || $got == "$expected" ]] || status="FAIL(ffprobe $got)"
    tally "$status"
    printf '%-5s %-36s %-40s %s\n' "$codec" "$flags" "$got" "$status"
  done
  for flags in "${timing_cases[@]}"; do
    [[ -n $flags ]] || continue
    # shellcheck disable=SC2086 # flags are intentionally word-split
    status=$(encode_and_check "$codec" $flags)
    if [[ $status == PASS && $codec == av1 && $flags == *--timestamps* ]]; then
      # IVF packet times (microsecond time base) must equal the input file's.
      got=$(ffprobe -v error -select_streams v:0 -show_entries packet=pts_time -of csv=p=0 \
        "$stream" | awk '{printf "%.3f\n", $1 * 1000}')
      ts_file=$(sed -n 's/.*--timestamps \([^ ]*\).*/\1/p' <<<"$flags")
      [[ $got == "$(tail -n +2 "$ts_file")" ]] || status="FAIL(ivf timestamps)"
    fi
    tally "$status"
    printf '%-5s %-77s %s\n' "$codec" "${flags//$WORK\//}" "$status"
  done
  for entry in "${RECONFIG_CASES[@]}"; do
    flags=${entry%%|*} expected=${entry##*|}
    # shellcheck disable=SC2086 # flags are intentionally word-split
    status=$(encode_and_check "$codec" $flags --rate-log "$WORK/rate.csv")
    for check in $expected; do
      got=$(awk -F, -v f="${check%%:*}" '
        NR == 1 { for (i = 1; i <= NF; i++) if ($i == "target_bps") col = i }
        NR > 1 && col && $1 == f { print $col }' "$WORK/rate.csv")
      [[ $status != PASS || $got == "${check##*:}" ]] || status="FAIL(target at ${check%%:*}: $got)"
    done
    tally "$status"
    printf '%-5s %-77s %s
' "$codec" "$flags" "$status"
  done
  for flags in "${RESIZE_CASES[@]}"; do
    # shellcheck disable=SC2086 # flags are intentionally word-split
    rate_log=()  # the rate log needs rate control; its keys are checked on this same stream
    [[ $flags != *--bitrate* ]] || rate_log=(--rate-log "$WORK/rate.csv")
    status=$(SRC=$WORK/resize.yuv JM_SPLIT=1 FRAME_SIZES="10:${W}x$H 8:$RESIZE_TO 6:${W}x$H" \
      encode_and_check "$codec" $flags "${rate_log[@]}")
    if [[ $status == PASS && $flags == *--bitrate* ]]; then
      keys=$(awk -F, '$2 == "Key" { printf "%s ", $1 }' "$WORK/rate.csv")
      # The switch keys at 10 and 18 restart the 12-frame key schedule (b6d34d473: an
      # unscheduled key restarts it), so no periodic key falls within the 24 frames.
      [[ $keys == "0 10 18 " ]] || status="FAIL(keys at $keys)"
    fi
    tally "$status"
    printf '%-5s %-77s %s\n' "$codec" "$flags" "$status"
  done
  for flags in "${DROP_CASES[@]}"; do
    flags=${flags//KBPS/${DROP_KBPS[$codec]:-8}}
    # shellcheck disable=SC2086 # flags are intentionally word-split
    status=$(encode_and_check "$codec" $flags --rate-log "$WORK/rate.csv")
    dropped=$(grep -c ',Dropped,' "$WORK/rate.csv" || true)
    [[ $status != PASS || $dropped -gt 0 ]] || status="FAIL(nothing dropped)"
    tally "$status"
    printf '%-5s %-65s %2d dropped %s\n' "$codec" "$flags" "$dropped" "$status"
  done
  for flags in "${refresh_cases[@]}"; do
    if [[ $codec == av1 && $flags == *--ltr-interval* ]]; then
      # shellcheck disable=SC2086 # flags are intentionally word-split
      if refusal=$(encode "$codec" "$(stream_path "$codec")" "$WORK/recon.yuv" $flags 2>&1); then
        status="FAIL(intra refresh beside frame ids accepted)"
      elif [[ $refusal == *"intra refresh"* ]]; then
        status=PASS
      else
        status="FAIL(refused for another reason)"
      fi
      tally "$status"
      printf '%-5s %-77s %s\n' "$codec" "$flags (refused)" "$status"
      continue
    fi
    # shellcheck disable=SC2086 # flags are intentionally word-split
    status=$(encode_and_check "$codec" $flags)
    layers=$(sed -n 's/.*--temporal-layers \([0-9]\).*/\1/p; s/.*--scalability L1T\([0-9]\).*/\1/p' <<<"$flags")
    if [[ $status == PASS && -n $layers ]]; then
      upper=$("$NANOCODEC" extract --codec "$codec" --input "$stream" --temporal-layers "$layers" \
        --list | awk '$1 > 0' | wc -l)
      ((upper > 0)) || status="FAIL(no access unit above layer 0)"
    fi
    tally "$status"
    printf '%-5s %-77s %s\n' "$codec" "$flags" "$status"
  done
  for entry in "${LOSS_CASES[@]}"; do
    IFS='|' read -r codecs flags recovery kind <<<"$entry"
    [[ $codecs == all || " $codecs " == *" $codec "* ]] || continue
    # shellcheck disable=SC2086 # flags are intentionally word-split
    status=$(encode_and_check "$codec" $flags --rate-log "$WORK/rate.csv")
    lost=$(sed -n 's/.*--simulate-loss \([0-9]*\).*/\1/p' <<<"$flags")
    got=$(awk -F, -v f=$((lost + 1)) '$1 == f { print $2 }' "$WORK/rate.csv")
    coded=$(awk -F, -v f="$lost" '$1 == f && ($2 == "Key" || $2 == "Inter")' "$WORK/rate.csv" | wc -l)
    bytes=$(stat -c %s "$WORK/recon.yuv")
    [[ $status != PASS || $coded == 1 ]] || status="FAIL(lost frame $lost coded $coded times)"
    [[ $status != PASS || $bytes == $(((FRAMES - 1) * W * H * 3 / 2)) ]] ||
      status="FAIL(reconstruction of $bytes bytes, not $((FRAMES - 1)) frames)"
    [[ $status != PASS || $got == "$recovery" ]] || status="FAIL(recovery frame $got)"
    if [[ $status == PASS && $kind == disposable ]]; then
      # shellcheck disable=SC2086 # flags are intentionally word-split
      rm -f "$WORK/whole.bin" "$WORK/whole.yuv"
      if ! encode "$codec" "$WORK/whole.bin" "$WORK/whole.yuv" ${flags/--simulate-loss $lost/}; then
        status="MISMATCH(encoder exit)"
      elif ! is_without_frame "$WORK/whole.yuv" "$WORK/recon.yuv" "$lost"; then
        status="FAIL(not disposable)"
      fi
    fi
    tally "$status"
    printf '%-5s %-65s %-5s %s\n' "$codec" "$flags" "$got" "$status"
  done
  if [[ $SECOND_REF_CODECS == *" $codec "* ]]; then
    for flags in "${SECOND_REF_CASES[@]}"; do
      # shellcheck disable=SC2086 # flags are intentionally word-split
      status=$(PERIOD=1000 SRC=$WORK/cut.yuv encode_and_check "$codec" $flags)
      tally "$status"
      printf '%-5s %-77s %s\n' "$codec" "$flags" "$status"
    done
  fi
  for entry in "${SCENE_CASES[@]}"; do
    IFS='|' read -r flags expected <<<"$entry"
    # shellcheck disable=SC2086 # flags are intentionally word-split
    status=$(PERIOD=1000 SRC=$WORK/cut.yuv encode_and_check "$codec" $flags \
      --rate-log "$WORK/rate.csv")
    keys=$(awk -F, '$2 == "Key" { printf "%s ", $1 }' "$WORK/rate.csv")
    [[ $status != PASS || $keys == "$expected" ]] || status="FAIL(keys at $keys)"
    tally "$status"
    printf '%-5s %-65s keys %-8s %s\n' "$codec" "$flags" "$keys" "$status"
  done
done

echo "realuse conformance: mismatches=$mismatches expectations=$expectations"
((mismatches == 0)) || exit 1
((expectations == 0)) || exit "$EXPECTATIONS_STATUS"
echo "realuse conformance: all streams bit-exact with the standard decoders and our own"
