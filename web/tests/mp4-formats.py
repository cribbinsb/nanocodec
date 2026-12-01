#!/usr/bin/env python3
"""Headless Chromium (GPU off): local MP4 files in HEVC, AV1 and VP9 are read frame by
frame (mp4.js, clip-source.js) wherever the browser decodes the codec, so a visitor's
file steps exactly as the sample clips do. The fixtures (tests/data/mp4-*-64x64.mp4,
6 frames each, coded by ffmpeg) must give every frame in order; a codec the browser
cannot decode (HEVC in Chromium without a platform decoder) must give null, the page's
cue to play the file in a <video> instead, never an error.

  python3 web/tests/mp4-formats.py
"""
import functools
import http.server
import json
import threading
from pathlib import Path

from playwright.sync_api import sync_playwright

WEB = Path(__file__).resolve().parents[1]
NO_GPU_ARGS = ['--disable-gpu', '--enable-unsafe-swiftshader']
FRAMES = 6
# Codecs headless Chromium decodes in software (HEVC needs a platform decoder).
MUST_DECODE = ('av1', 'vp9')
READ = """async ({ codecs, frames }) => {
  const { ClipSource } = await import('/clip-source.js');
  const out = {};
  for (const codec of codecs) {
    try {
      const source = await ClipSource.open(`/tests/data/mp4-${codec}-64x64.mp4`, 30);
      if (!source) { out[codec] = null; continue; }
      const sizes = [];
      for (let i = 0; i < frames; i++) { const frame = await source.frame(i); sizes.push(`${frame.displayWidth}x${frame.displayHeight}`); frame.close(); }
      source.close();
      out[codec] = sizes;
    } catch (error) { out[codec] = `error: ${error.message}`; }
  }
  return out;
}"""


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass


def main():
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), functools.partial(Quiet, directory=str(WEB)))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with sync_playwright() as p:
        browser = p.chromium.launch(headless=True, args=NO_GPU_ARGS)
        page = browser.new_page()
        page.goto(f'http://127.0.0.1:{server.server_port}/tests/capture-identity.html')
        read = page.evaluate(READ, {'codecs': ['hevc', 'av1', 'vp9'], 'frames': FRAMES})
        browser.close()
    server.shutdown()
    for codec, frames in read.items():
        assert frames is None or frames == ['64x64'] * FRAMES, (codec, frames)
    for codec in MUST_DECODE:
        assert read[codec] == ['64x64'] * FRAMES, (codec, read[codec])
    print(json.dumps({'status': 'pass', 'frame_by_frame': {codec: frames is not None for codec, frames in read.items()}}))


if __name__ == '__main__':
    main()
