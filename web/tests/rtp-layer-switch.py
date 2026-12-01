#!/usr/bin/env python3
"""Headless Chromium: spatial SVC over the RTP link, switching the layer shown (after
tools/web/build.sh). For VP9 (carried over RTP since 2026-11-27, docs/handoff/rtp.md)
and AV1, two spatial layers: view A runs over RTP at the full layer, the layer picker
drops to the base (shown upscaled, the badge says BASE LAYER S0, the link monitor's
"On screen" names it) and goes back up, which waits for the key frame the page asks the
encoder for and then shows the full size again, the picture never freezing. The
receiver's key starts the switch up, as the bitstream link's key frame does
(decode-worker.js `switchAtKey`).

  python3 web/tests/rtp-layer-switch.py
"""
import functools
import http.server
import threading
from pathlib import Path

from playwright.sync_api import sync_playwright

WEB = Path(__file__).resolve().parents[1]
CODECS = ('vp9', 'av1')
# Waits for the page (ms): a start, and a switch (up: the next key, asked for at once).
START_MS, SWITCH_MS = 90000, 30000
BADGE = "document.querySelector('.frame-badge').textContent"
ON_SCREEN = "[...document.querySelectorAll('.link-stat')].find(c => c.textContent.startsWith('On screen'))?.querySelector('b').textContent"

# Software rendering only: a page test never touches the machine's GPU (a driver fault took the PC down, 2026-12-01).
NO_GPU_ARGS = ['--disable-gpu', '--enable-unsafe-swiftshader']


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass


def set_control(page, selector, value):
    """Set view A's control (some are in its collapsed Advanced section) as the visitor would."""
    page.evaluate(f"(() => {{ const c = document.querySelector('{selector}'); c.value = '{value}'; c.dispatchEvent(new Event('change')); }})()")


def check(page, codec):
    page.locator('.codec-picker').first.select_option(codec)
    set_control(page, '.spatial-layers', '2')
    page.locator('[data-link="rtp"]').first.click()
    assert not page.locator('[data-link="rtp"]').first.is_disabled(), f'{codec}: RTP is offered with spatial layers'
    page.wait_for_function(f"{BADGE}.startsWith('RTP · RECEIVED') && !{BADGE}.includes('BASE LAYER') && document.querySelector('#summary').textContent.includes('2 spatial layers')",
                           timeout=START_MS)
    page.wait_for_function(f"({ON_SCREEN} ?? '').startsWith('full size')", timeout=START_MS)
    set_control(page, '.operating-point', '1')
    page.wait_for_function(f"{BADGE}.includes('BASE LAYER S0')", timeout=SWITCH_MS)
    page.wait_for_function(f"({ON_SCREEN} ?? '').startsWith('base layer S0')", timeout=SWITCH_MS)
    set_control(page, '.operating-point', '0')
    page.wait_for_function(f"!{BADGE}.includes('BASE LAYER')", timeout=SWITCH_MS)
    page.wait_for_function(f"({ON_SCREEN} ?? '').startsWith('full size')", timeout=SWITCH_MS)
    frozen = page.evaluate("[...document.querySelectorAll('.link-stat')].find(c => c.textContent.startsWith('Frozen')).querySelector('b').textContent")
    assert frozen == '0', f'{codec}: the picture froze while switching ({frozen} frames)'
    print(f'{codec}: RTP, two spatial layers: down to the base and back up to the full layer')


def main():
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), functools.partial(Quiet, directory=str(WEB)))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    errors = []
    with sync_playwright() as p:
        browser = p.chromium.launch(headless=True, args=NO_GPU_ARGS)
        page = browser.new_page(viewport={'width': 1440, 'height': 1000})
        page.on('pageerror', lambda error: errors.append(str(error)))
        page.goto(f'http://127.0.0.1:{server.server_port}/?views=live')
        page.wait_for_function("document.querySelector('#session-stats').textContent.includes('fps')", timeout=START_MS)
        for codec in CODECS:
            check(page, codec)
        browser.close()
    server.shutdown()
    assert not errors, errors
    print('rtp layer switch: pass')


if __name__ == '__main__':
    main()
