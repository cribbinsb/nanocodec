#!/usr/bin/env python3
"""The files `nanocodec::mux` writes, read by FFmpeg and by browsers.

The example `mux_files` (crates/nanocodec/examples) codes a clip whose pictures show their
own number and which way is up, and writes it with uneven times that begin at one second. For
every codec and container, whole and in segments, this checks that

- FFmpeg (ffprobe and a full decode) finds every picture at its own time from 0 on, the marked
  keys and droppable packets, the rotation, and the sound packet for packet;
- a clip that begins between two keys begins with the right picture, and so does one of its key
  and the pictures from an anchor on (`ltr.anchor_interval`), up to the end or to a picture;
- each browser gives the right size (turned where rotated), duration and picture at every place
  sought, plays the sound, and takes the segments through Media Source Extensions too.

    cargo build --profile gate -p nanocodec --example mux_files
    python3 tools/ci/mux_check.py --bin target/gate/examples/mux_files [--browsers chrome,firefox]

A codec a browser cannot decode at all is reported as not tested, and what a browser is known not
to do with any such file (`known_limit`) as not right, never as passed.
"""

from __future__ import annotations

import argparse
import functools
import http.server
import json
import re
import subprocess
import sys
import tempfile
import threading
from dataclasses import dataclass, field
from pathlib import Path

WIDTH, HEIGHT, SQUARE = 256, 160, 32
FRAMES, FIRST_S = 60, 1.0
NUMBER_ROW, NUMBER_BITS = 2, 6
CHROME = "/usr/bin/google-chrome"
CODECS = {"h264": ("mp4", "mkv"), "hevc": ("mp4", "mkv"), "vvc": ("mp4",),
          "av1": ("mp4", "mkv", "webm"), "vp9": ("mp4", "mkv", "webm")}
#: What `MediaSource` and `canPlayType` call each codec.
MIME = {"h264": "avc3.640028", "hevc": "hev1.1.6.L93.B0", "vvc": "vvi1.1.L51",
        "av1": "av01.0.04M.08", "vp9": "vp09.00.10.08"}
SOUND_MIME = {"aac": "mp4a.40.2", "opus": "opus"}
#: Samples at 48 kHz before the beginning (the coder's own delay), and in a packet.
SOUND_SHAPE = {"aac": (1024, 1024), "opus": (312, 960)}
#: Matroska times are whole milliseconds; MP4's are exact.
TOLERANCE_S = {"mp4": 1e-5, "mkv": 1.1e-3, "webm": 1.1e-3}


@dataclass(frozen=True)
class Case:
    """One file: the example's options."""
    codec: str
    container: str
    segments: bool = False
    delay: bool = False
    anchors: bool = False
    given_dts: bool = False
    rotate: int = 0
    start: int = 0
    end: int = 0
    sound: str = ""

    def name(self) -> str:
        words = [self.codec, self.container]
        words += [w for w in ("segments", "delay", "anchors", "given_dts") if getattr(self, w)]
        words += [f"rotate{self.rotate}"] * bool(self.rotate) + [f"start{self.start}"] * bool(self.start)
        words += [f"end{self.end}"] * bool(self.end)
        return "-".join(words + [self.sound] * bool(self.sound))


@dataclass
class Written:
    """A case's file and what the example says it holds."""
    case: Case
    path: Path
    facts: dict
    times: list[float] = field(default_factory=list)  # of every picture in it, from the file's 0

    def shown(self) -> dict[int, float]:
        """Picture number -> its time, for the pictures that are shown."""
        return {n: t for n, t in enumerate(self.times, self.facts["frames"] - len(self.times)) if t > -1e-6}

    def duration(self) -> float:
        return self.facts["end"] / 1e6 - self.zero()

    def zero(self) -> float:
        """The file's 0 on the packets' clock."""
        return min(self.facts["pts"]) / 1e6 - self.times[0]


def cases() -> list[Case]:
    out = []
    for codec, containers in CODECS.items():
        for container in containers:
            for segments in (False, True):
                sound = "opus" if container == "webm" or codec in ("av1", "vp9") else "aac"
                base = {"codec": codec, "container": container, "segments": segments}
                out += [Case(**base), Case(**base, delay=True, sound=sound),
                        Case(**base, delay=True, given_dts=True)]
                out += [Case(**base, rotate=turn) for turn in (90, 180, 270)]
                if container == "mp4":
                    # Not from a picture VP9 only shows again (28 in the first stream with a delay, 27
                    # in the one with anchors): FFmpeg leaves it out with the hidden packet it came in.
                    out += [Case(**base, start=27, sound=sound), Case(**base, start=27, delay=True),
                            Case(**base, start=27, anchors=True), Case(**base, start=28, anchors=True, delay=True)]
                    # Over the key at 40; and one picture for a moment.
                    out += [Case(**base, start=27, end=47, anchors=True, delay=delay) for delay in (False, True)
                            if not (delay and codec == "vp9")]
                    out += [Case(**base, start=33, end=33, anchors=True)]
    return out


def run(command: list) -> str:
    done = subprocess.run([str(c) for c in command], capture_output=True, text=True, check=False)
    if done.returncode:
        raise RuntimeError(f"{command[0]}: {done.stderr[-400:]}")
    return done.stdout


def packets_of(path: Path, stream: str, data: bool = False) -> tuple[dict, list[dict]]:
    probe = json.loads(run(["ffprobe", "-v", "error", "-select_streams", stream, "-show_streams",
                            "-show_packets", *(["-show_data"] if data else []), "-of", "json", path]))
    return probe["streams"][0], probe["packets"]


def unhex(dump: str) -> str:
    """The digits of ffprobe's hex dump (`offset: aabb ccdd ...  text`)."""
    return "".join(re.sub(r"\s", "", line.split(": ", 1)[1][:39]) for line in dump.strip().splitlines())


def make_sound(work: Path) -> dict[str, list[str]]:
    """A tone as AAC and as Opus in the example's packet files; each packet's bytes."""
    out = {}
    for codec, suffix, coder in (("aac", "m4a", "aac"), ("opus", "webm", "libopus")):
        source = work / f"tone.{suffix}"
        run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "sine=440:sample_rate=48000:duration=2.4", "-ac", "2",
             "-c:a", coder, "-b:a", "64k", "-y", source])
        stream, packets = packets_of(source, "a", data=True)
        delay, length = SOUND_SHAPE[codec]
        lines = [f"{codec} {unhex(stream['extradata'])} 48000"]
        lines += [f"{n * length - delay} {length} {unhex(p['data'])}" for n, p in enumerate(packets)]
        (work / f"{codec}.txt").write_text("\n".join(lines) + "\n")
        out[codec] = [line.split(" ")[2] for line in lines[1:]]
    return out


def write(binary: Path, case: Case, work: Path) -> Written:
    path = work / f"{case.name()}.{case.container}"
    options = [f"--{name.replace('_', '-')}" for name in ("segments", "delay", "anchors", "given_dts")
               if getattr(case, name)]
    options += ["--rotate", case.rotate]
    options += ["--start", case.start] if case.start else []
    options += ["--end", case.end] if case.end else []
    options += ["--sound", work / f"{case.sound}.txt"] if case.sound else []
    facts = json.loads(run([binary, case.codec, path, *options]))
    times = sorted(t / 1e6 for t in facts["pts"])
    zero = times[case.start - facts["frames"]]  # they end with the last picture
    return Written(case, path, facts, [t - zero for t in times])


def number_of(squares) -> int:
    """The number a picture shows, from the middle of each of its squares, the right way up."""
    first = NUMBER_ROW * WIDTH // SQUARE
    return sum((squares[first + bit] > 128) << bit for bit in range(NUMBER_BITS))


def upright(rotate: int) -> list[str]:
    """FFmpeg filters that undo the turn it makes of its own accord."""
    undo = {0: "", 90: "transpose=2", 180: "hflip,vflip", 270: "transpose=1"}[rotate]
    return ["-vf", undo] if undo else []


def fragment_marks(data: bytes) -> list[bool]:
    """`sample_is_depended_on` 2 (no) in the video `trun`s, the first of each `moof` (14496-12 §8.8.8)."""
    marks = []
    for moof in re.finditer(b"moof", data):
        at = data.index(b"trun", moof.start()) + 4
        count = int.from_bytes(data[at + 4:at + 8], "big")
        # After version, flags, count and data offset: duration, size, flags, composition offset.
        marks += [data[at + 12 + 16 * n + 9] >> 6 == 2 for n in range(count)]
    return marks


def block_marks(data: bytes) -> list[bool]:
    """The discardable flag of track 1's `SimpleBlock`s (RFC 9559 §10.2)."""
    marks, at = [], data.index(bytes.fromhex("1f43b675"))
    cluster, timestamp, block = 0x1F43B675, 0xE7, 0xA3
    while at < len(data):
        length = 9 - data[at].bit_length()
        name = int.from_bytes(data[at:at + length], "big")
        at += length
        length = 9 - data[at].bit_length()
        size = int.from_bytes(data[at:at + length], "big") & ((1 << 7 * length) - 1)
        at += length
        if name == cluster:
            continue  # into it
        if name == block and data[at] == 0x81:
            marks.append(bool(data[at + 3] & 1))
        elif name not in (timestamp, block):
            break  # the cues
        at += size
    return marks


def droppable_marks(file: Written) -> list[bool]:
    """Which packets are marked droppable. FFmpeg reads only a whole MP4's marks (`sdtp`), and only
    without its parsers; those of fragments and Matroska are read here."""
    if file.case.container != "mp4":
        return block_marks(file.path.read_bytes())
    if file.case.segments:
        return fragment_marks(file.path.read_bytes())
    lines = run(["ffmpeg", "-v", "error", "-fflags", "noparse+nofillin", "-i", file.path, "-map", "0:v", "-c", "copy",
                 "-copyinkf", "-copypriorss", "1", "-f", "framecrc", "-"]).splitlines()
    return ["F=0x10" in line or "F=0x14" in line for line in lines if not line.startswith("#")]


def check_ffmpeg(file: Written, sounds: dict[str, list[str]]) -> str:
    """The first fault FFmpeg finds, or nothing."""
    case, tolerance = file.case, TOLERANCE_S[file.case.container]
    stream, packets = packets_of(file.path, "v")
    expected = [p / 1e6 - file.zero() for p in file.facts["pts"]]
    found = [float(p["pts_time"]) for p in packets]
    if len(found) != len(expected) or any(abs(a - b) > tolerance for a, b in zip(found, expected)):
        return f"times {found[:6]} for {expected[:6]}"
    decode = [float(p["dts_time"]) for p in packets if "dts_time" in p]
    if any(b <= a for a, b in zip(decode, decode[1:])):
        return "decoding times do not ascend"
    if [p["flags"][0] == "K" for p in packets] != file.facts["key"]:
        return "other keys"
    marked = droppable_marks(file)
    if marked != file.facts["droppable"]:
        return f"{sum(marked)} packets marked droppable for {sum(file.facts['droppable'])}"
    turns = [int(d["rotation"]) for d in stream.get("side_data_list", []) if "rotation" in d]
    if (-turns[0] if turns else 0) % 360 != case.rotate:
        return f"rotation {turns}"
    if case.sound:
        sound, heard = packets_of(file.path, "a", data=True)
        delay, length = SOUND_SHAPE[case.sound]
        packets, missing = [unhex(p["data"]) for p in heard], len(sounds[case.sound]) - len(heard)
        if sound["codec_name"] != case.sound or packets != sounds[case.sound][missing:]:
            return f"other sound: {len(heard)} packets of {len(sounds[case.sound])}"
        # Matroska has no time before 0 for AAC's priming; a clip's sound begins with its key, and
        # FFmpeg leaves out what is well before an edit list's beginning.
        begins = (missing * length - delay) / 48_000 + FIRST_S - file.zero()
        if begins > 0 if case.start else missing != (case.container != "mp4" and case.sound == "aac"):
            return f"{missing} packets of sound missing"
        if abs(float(heard[0]["pts_time"]) - begins) > tolerance:
            return f"sound begins at {heard[0]['pts_time']}, not {begins:.4f}"
    decoded = subprocess.run(
        ["ffmpeg", "-nostdin", "-v", "error", "-i", str(file.path), "-map", "0:v", *upright(case.rotate),
         "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", "gray", "-"],
        capture_output=True, check=False)
    if decoded.returncode:
        return f"decode: {decoded.stderr[-300:]!r}"
    size = WIDTH * HEIGHT
    pictures = [decoded.stdout[i:i + size] for i in range(0, len(decoded.stdout), size)]
    middle = SQUARE // 2
    numbers = [number_of([p[y * WIDTH + x] for y in range(middle, HEIGHT, SQUARE)
                          for x in range(middle, WIDTH, SQUARE)]) for p in pictures]
    if case.start and case.segments:
        # FFmpeg does not leave out what a fragmented file's edit list does: it gives those
        # pictures times below 0.
        numbers = [n for n in numbers if n >= case.start]
    if numbers != list(range(case.start, file.facts["frames"])):
        return f"pictures {numbers}"
    return ""


# Loads a file (by URL, or by segments through MediaSource), then for each time sought gives the
# number shown and whether the white corner is where the turned picture has it.
PAGE = """
async ({url, mime, sizes, times, sound, square}) => {
  document.body.innerHTML = '<video muted playsinline></video>';
  const video = document.querySelector('video');
  const until = (target, name) => new Promise((ok, bad) => {
    const timer = setTimeout(() => bad(new Error('no ' + name)), 8000);
    target.addEventListener(name, () => { clearTimeout(timer); ok(); }, {once: true});
    video.addEventListener('error', () => bad(new Error('error: ' + video.error?.message)), {once: true});
  });
  if (sizes) {
    if (!MediaSource.isTypeSupported(mime)) return {unsupported: true};
    const source = new MediaSource();
    video.src = URL.createObjectURL(source);
    await until(source, 'sourceopen');
    const buffer = source.addSourceBuffer(mime);
    const bytes = await (await fetch(url)).arrayBuffer();
    let at = 0;
    for (const size of sizes) {
      const done = until(buffer, 'updateend');
      buffer.appendBuffer(bytes.slice(at, at + size));
      await done;
      at += size;
    }
    source.endOfStream();
  } else {
    if (video.canPlayType(mime) === '') return {unsupported: true};
    video.src = url;
  }
  if (video.readyState < 2) await until(video, 'loadeddata');
  const [width, height] = [video.videoWidth, video.videoHeight];
  const canvas = document.createElement('canvas');
  [canvas.width, canvas.height] = [width, height];
  const context = canvas.getContext('2d', {willReadFrequently: true});
  const seen = [];
  const look = () => {
    context.drawImage(video, 0, 0);
    const green = context.getImageData(0, 0, width, height).data;
    const squares = [];
    for (let y = square / 2; y < height; y += square)
      for (let x = square / 2; x < width; x += square) squares.push(green[4 * (y * width + x) + 1]);
    seen.push(squares);
  };
  // Until it is painted: on a busy machine the canvas is black for longer.
  for (let tries = 0; tries < 20 && !(seen[0]?.some(sample => sample > 0)); tries++) {
    await new Promise(r => setTimeout(r, 250));
    seen.length = 0;
    look();
  }
  for (const time of times) {
    const done = until(video, 'seeked');
    video.currentTime = time;
    await done;
    await new Promise(r => setTimeout(r, 60));
    look();
  }
  const result = {width, height, duration: video.duration, seen};
  if (sound) {
    video.currentTime = 0;
    await video.play();
    await until(video, 'ended');
    result.sound = video.mozHasAudio ?? video.webkitAudioDecodedByteCount > 0;
  }
  return result;
}
"""


def turned(picture: list[int], width: int, height: int, rotate: int) -> list[int]:
    """`picture` (width x height squares as shown) turned back `rotate` degrees."""
    for _ in range(rotate // 90):
        picture = [picture[y * width + x] for x in reversed(range(width)) for y in range(height)]
        width, height = height, width
    return picture


def check_browser(page, port: int, file: Written, mse: bool) -> str:
    """The first fault of one browser, or nothing."""
    case = file.case
    kind = "video/x-matroska" if case.container == "mkv" else f"video/{case.container}"
    codecs = [MIME[case.codec]] + ([SOUND_MIME[case.sound]] if case.sound else [])
    shown = file.shown()
    ends = [*[t for t in list(shown.values())[1:]], file.duration()]
    # A Matroska stream has no index to seek by and no duration.
    endless = case.container != "mp4" and case.segments and not mse
    wanted = [] if endless else [n for n in shown if (n - case.start) % 7 == 3]
    middle = {n: (shown[n] + ends[n - case.start]) / 2 for n in wanted}
    result = page.evaluate(PAGE, {
        "url": f"http://127.0.0.1:{port}/{file.path.name}", "mime": f'{kind}; codecs="{", ".join(codecs)}"',
        "sizes": file.facts["segments"] if mse else None, "times": list(middle.values()),
        "sound": bool(case.sound), "square": SQUARE})
    if result.get("unsupported"):
        return "unsupported"
    size = (HEIGHT, WIDTH) if case.rotate % 180 else (WIDTH, HEIGHT)
    if (result["width"], result["height"]) != size:
        return f"size {result['width']}x{result['height']} for {size[0]}x{size[1]}"
    pictures = [turned(p, size[0] // SQUARE, size[1] // SQUARE, case.rotate) for p in result["seen"]]
    numbers = [number_of(p) for p in pictures]
    if numbers != [case.start, *wanted]:
        return f"pictures {numbers} for {[case.start, *wanted]}"
    if any(p[0] < 200 for p in pictures):
        return "the picture is not the right way up"
    # Sound may end up to a packet after the pictures.
    # A WebM block has no duration of its own: at the end of a stream one frame is guessed.
    late = 0.05 if case.sound or (mse and case.container == "webm") else 0.002
    if not endless and not -0.002 < result["duration"] - file.duration() < late:
        return f"duration {result['duration']} for {file.duration():.3f}"
    if case.sound and not result["sound"]:
        return "no sound decoded"
    return ""


def known_limit(browser: str, case: Case, mse: bool) -> str:
    """What `browser` is known not to do with such a file, whoever wrote it: files that
    FFmpeg cut, turned, reordered or clustered behaved the same (2026-12-26, Chrome 154, Firefox
    150), except where noted."""
    if mse:
        # Chrome turns the same file given by URL; no other writer's file was compared there.
        turned_webm = case.container == "webm" and case.rotate
        return "does not turn WebM pictures given through MSE" if turned_webm else ""
    if browser == "firefox" and case.start:
        return "shows the pictures before an edit list's beginning too"
    if browser == "chrome" and case.start and case.segments:
        return "a fragmented file's edit list: other duration, or the picture before at time 0"
    if browser == "firefox" and case.container != "mp4" and case.rotate:
        return "does not turn Matroska pictures"
    if browser == "firefox" and case.container == "mkv" and case.codec == "hevc":
        return "does not seek past the second cluster of HEVC in Matroska"
    if browser == "firefox" and case.container == "mkv" and case.delay:
        return "seeks to other pictures in Matroska with B frames"
    return ""


class Quiet(http.server.SimpleHTTPRequestHandler):
    """Serves the files, with the byte ranges players seek by."""

    def log_message(self, *args) -> None:
        pass

    def do_GET(self) -> None:
        path = Path(self.translate_path(self.path))
        if not path.is_file():
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.end_headers()
            self.wfile.write(b"<!doctype html><body></body>")
            return
        data = path.read_bytes()
        asked = re.fullmatch(r"bytes=(\d+)-(\d*)", self.headers.get("Range", ""))
        first = int(asked[1]) if asked else 0
        last = min(int(asked[2]) if asked and asked[2] else len(data) - 1, len(data) - 1)
        self.send_response(206 if asked else 200)
        kind = {".mkv": "video/x-matroska"}.get(path.suffix, f"video/{path.suffix[1:]}")
        self.send_header("Content-Type", kind)
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Content-Length", str(last + 1 - first))
        if asked:
            self.send_header("Content-Range", f"bytes {first}-{last}/{len(data)}")
        self.end_headers()
        try:
            self.wfile.write(data[first:last + 1])
        except (BrokenPipeError, ConnectionResetError):
            pass  # a player gives up a range when it seeks


def browser_checks(files: list[Written], browsers: list[str], work: Path) -> tuple[int, int]:
    """(passed, failed) over every browser, printing faults and what was not tested."""
    sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "web"))
    from browser_engines import playwright_environment
    playwright_environment()
    from playwright.sync_api import Error as PlaywrightError
    from playwright.sync_api import sync_playwright
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(Quiet, directory=str(work)))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    port, passed, failed = server.server_port, 0, 0
    with sync_playwright() as p:
        for name in browsers:
            options = {"executable_path": CHROME, "args": ["--autoplay-policy=no-user-gesture-required"]}
            browser = p.chromium.launch(**options) if name == "chrome" else p.firefox.launch(
                firefox_user_prefs={"media.autoplay.default": 0})
            untested: dict[str, int] = {}
            limited: dict[str, int] = {}
            tested: dict[str, int] = {}
            for file in files:
                # MSE throws away what an edit list puts before 0, the key with it.
                by_segment = file.case.segments and file.case.container != "mkv" and not file.case.start
                for mse in (False, True) if by_segment else (False,):
                    way = f"{file.case.codec} {file.case.container}{' MSE' if mse else ''}"
                    page = browser.new_page()
                    page.goto(f"http://127.0.0.1:{port}/")
                    try:
                        fault = check_browser(page, port, file, mse)
                    except PlaywrightError as error:
                        fault = str(error).splitlines()[0]
                    page.close()
                    if fault == "unsupported":
                        untested[way] = untested.get(way, 0) + 1
                    elif fault and (limit := known_limit(name, file.case, mse)):
                        limited[limit] = limited.get(limit, 0) + 1
                    elif fault:
                        failed += 1
                        print(f"FAIL {name} {file.case.name()}{' MSE' if mse else ''}: {fault}")
                    else:
                        passed += 1
                        tested[way] = tested.get(way, 0) + 1
            print(f"{name} {browser.version}: right: {tested}; NOT TESTED (it says it cannot): {untested}")
            for limit, count in limited.items():
                print(f"{name} NOT RIGHT, a limit of the browser, {count} files: {limit}")
            browser.close()
    server.shutdown()
    return passed, failed


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n", maxsplit=1)[0])
    parser.add_argument("--bin", type=Path, required=True, help="the built example mux_files")
    parser.add_argument("--browsers", default="", help="chrome,firefox: also check in these")
    parser.add_argument("--only", default="", help="only cases whose name contains this")
    args = parser.parse_args()
    failed = 0
    with tempfile.TemporaryDirectory(prefix="nanocodec-mux-") as directory:
        work = Path(directory)
        sounds = make_sound(work)
        files = [write(args.bin.resolve(), case, work) for case in cases() if args.only in case.name()]
        for file in files:
            if fault := check_ffmpeg(file, sounds):
                failed += 1
                print(f"FAIL ffmpeg {file.case.name()}: {fault}")
        print(f"ffmpeg: {len(files) - failed} of {len(files)} files right")
        if args.browsers:
            passed, wrong = browser_checks(files, args.browsers.split(","), work)
            failed += wrong
            print(f"browsers: {passed} of {passed + wrong} right")
    return int(failed > 0)


if __name__ == "__main__":
    sys.exit(main())
