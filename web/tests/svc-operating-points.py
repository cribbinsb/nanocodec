#!/usr/bin/env python3
"""Spatial SVC in headless Chromium: the demo's `svc` preset, both operating points.

The browser module (web/pkg, tools/web/build.sh) encodes a short synthetic clip
with the AV1 `svc` preset (presets/av1-svc.toml: a half-size base layer and the
full-size layer). Three BrowserDecoders decode it in the page, as the decode
worker does (decode-worker.js): one at operating point 0 (full size), one at
operating point 1 (the base, dropping the full-size layer's OBUs), and one that
switches on the fly the way the demo does: down to the base at once, back up at
the key frame the page then asks the encoder for. Every decoded picture must
equal the native decoder's (`nanocodec decode --operating-point N --frame-md5`)
on the same stream, by MD5, so the browser path is the product's.
"""
import functools
import hashlib
import http.server
import os
import struct
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

from playwright.sync_api import sync_playwright

WEB = Path(__file__).resolve().parents[1]
REPO = WEB.parent
WIDTH, HEIGHT, FRAMES, FPS = 160, 96, 12, 30
# The switching decoder: down to the base before this frame, a key requested
# and the switch back up taken at the key frame.
DOWN_AT, KEY_AT = 4, 8

PAGE_SCRIPT = '''async ([width, height, frames, downAt, keyAt]) => {
  const module = await import('/pkg/nc_web.js');
  await module.default();
  const encoder = new module.BrowserEncoder('av1', width, height, 180, 30, 900, 'svc');
  const full = new module.BrowserDecoder('av1'), base = new module.BrowserDecoder('av1');
  const switching = new module.BrowserDecoder('av1');
  base.set_operating_point(1);
  const out = { packets: [], full: [], base: [], switching: [], keys: [] };
  const picture = d => ({ width: d.width, height: d.height, i420: Array.from(d.decoded_i420()) });
  let pending = null;
  for (let frame = 0; frame < frames; frame++) {
    const rgba = new Uint8Array(width * height * 4);
    for (let y = 0; y < height; y++) for (let x = 0; x < width; x++) {
      const i = (y * width + x) * 4;
      rgba.set([(x * 3 + y + frame * 5) & 255, (x + y * 2 + frame * 3) & 255,
        ((x ^ y) + frame * 7) & 255, 255], i);
    }
    if (frame === keyAt) encoder.request_keyframe();
    const packet = encoder.encode(rgba);
    out.packets.push(Array.from(packet)); out.keys.push(encoder.key);
    full.decode(packet); out.full.push(picture(full));
    base.decode(packet); out.base.push(picture(base));
    // As decode-worker.js: down at once, up at the next key frame.
    if (frame === downAt) switching.set_operating_point(1);
    if (frame === downAt + 1) pending = 0;
    if (encoder.key && pending !== null) { switching.set_operating_point(pending); pending = null; }
    switching.decode(packet); out.switching.push(picture(switching));
  }
  return out;
}'''


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *_):
        pass


def native_binary() -> Path:
    sys.path.insert(0, str(REPO / "eval"))
    from nceval.config import find_tool  # noqa: E402
    return Path(os.environ.get("NC_NANOCODEC_BIN") or find_tool("nanocodec"))


def write_ivf(path: Path, packets: list[bytes]) -> None:
    header = struct.pack("<4sHH4sHHIIII", b"DKIF", 0, 32, b"AV01", WIDTH, HEIGHT, FPS, 1,
                         len(packets), 0)
    with path.open("wb") as out:
        out.write(header)
        for pts, packet in enumerate(packets):
            out.write(struct.pack("<IQ", len(packet), pts) + packet)


def native_md5(binary: Path, stream: Path, operating_point: int) -> list[str]:
    result = subprocess.run([str(binary), "decode", "--codec", "av1", "--film-grain", "0",
                             "--operating-point", str(operating_point), "--input", str(stream),
                             "--frame-md5", "-"], capture_output=True, text=True, check=True)
    return [line.strip().lower() for line in result.stdout.splitlines() if line.strip()]


def md5s(pictures: list[dict]) -> list[str]:
    return [hashlib.md5(bytes(p["i420"])).hexdigest() for p in pictures]


def main() -> None:
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0),
                                             functools.partial(Quiet, directory=str(WEB)))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with sync_playwright() as p:
            browser = p.chromium.launch(headless=True)
            page = browser.new_page()
            page.goto(f"http://127.0.0.1:{server.server_port}/index.html")
            out = page.evaluate(PAGE_SCRIPT, [WIDTH, HEIGHT, FRAMES, DOWN_AT, KEY_AT])
            browser.close()
    finally:
        server.shutdown()
    assert out["keys"][0] and out["keys"][KEY_AT], "the first frame and the requested one are keys"
    assert all((p["width"], p["height"]) == (WIDTH, HEIGHT) for p in out["full"])
    assert all((p["width"], p["height"]) == (WIDTH // 2, HEIGHT // 2) for p in out["base"])
    binary = native_binary()
    with tempfile.TemporaryDirectory(prefix="svc-web-") as scratch:
        stream = Path(scratch) / "svc.ivf"
        write_ivf(stream, [bytes(p) for p in out["packets"]])
        full, base = native_md5(binary, stream, 0), native_md5(binary, stream, 1)
    assert md5s(out["full"]) == full, "operating point 0 differs from the native decoder"
    assert md5s(out["base"]) == base, "operating point 1 differs from the native decoder"
    expected = full[:DOWN_AT] + base[DOWN_AT:KEY_AT] + full[KEY_AT:]
    assert md5s(out["switching"]) == expected, "switching decoder differs from the native decodes"
    print(f"PASS AV1 SVC in Chromium: op 0 ({WIDTH}x{HEIGHT}) and op 1 ({WIDTH // 2}x"
          f"{HEIGHT // 2}) equal the native decoder on {FRAMES} frames; switched down at "
          f"frame {DOWN_AT}, back up at the key at frame {KEY_AT}")


if __name__ == "__main__":
    main()
