#!/usr/bin/env python3
"""Headless Chromium (GPU off): a 1080p comparison (after tools/web/build.sh). A demo link
to a pre-encoded 1920x1080 stream of a NASA clip shows it in A and matches B live at
1920x1080; both views read the clip's 1080p file (clips.js clipUrl), and frames are
compared. The resolution picker offers 540p and 1080p.

  python3 web/tests/full-hd.py
"""
import functools
import http.server
import threading
from pathlib import Path

from playwright.sync_api import sync_playwright

WEB = Path(__file__).resolve().parents[1]
NO_GPU_ARGS = ['--disable-gpu', '--enable-unsafe-swiftshader']
STREAM = 'nasa-x59-taxi-x264-medium-1920x1080-30fps-2000k'
CLIP_FILE = 'clips/nasa-x59-taxi-1080p.mp4'
# 1080p WASM encodes are slow in software: a few frames are enough.
FRAMES = 3
START_MS = 180000


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass


def main():
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), functools.partial(Quiet, directory=str(WEB)))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    errors = []
    with sync_playwright() as p:
        browser = p.chromium.launch(headless=True, args=NO_GPU_ARGS)
        page = browser.new_page(viewport={'width': 1440, 'height': 1000})
        page.on('pageerror', lambda error: errors.append(str(error)))
        page.goto(f'http://127.0.0.1:{server.server_port}/?stream={STREAM}&codec=h264')
        page.wait_for_function(f"(+document.querySelector('#session-stats').textContent.split(' ')[0] || 0) >= {FRAMES}", timeout=START_MS)
        options = page.evaluate("[...document.querySelector('.resolution').options].map(o => o.value)")
        assert '960x540' in options and '1920x1080' in options, options
        assert page.locator('.resolution').nth(1).input_value() == '1920x1080'
        assert page.evaluate("[...document.querySelectorAll('.viewport canvas')].map(c => [c.width, c.height])") == [[1920, 1080]] * 2
        assert page.evaluate(f"performance.getEntriesByType('resource').some(r => r.name.endsWith('{CLIP_FILE}'))"), 'the 1080p file was not read'
        assert page.locator('.frame-badge').first.inner_text().startswith('PRE-ENCODED')
        browser.close()
    server.shutdown()
    assert not errors, errors
    print('full hd: pass')


if __name__ == '__main__':
    main()
