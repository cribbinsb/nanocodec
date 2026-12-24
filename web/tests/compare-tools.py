#!/usr/bin/env python3
"""Headless Chromium (GPU off): the comparison tools on the views (after tools/web/build.sh).

- B's metrics say how B compares with A (deltas.js) when both code one size and rate;
- the A/B flip: holding 1 shows A in both views until it is released, a tap of 2 keeps
  B in both until the next tap (mirror.js);
- the wipe layout: B over A right of a divider that drags, at any zoom;
- each view's − / + / fullscreen buttons, and the zoom chip;
- a video file dropped on the page becomes the source;
- the one-click showcases (showcases.js) set up both views and analysis.

  python3 web/tests/compare-tools.py
"""
import functools
import http.server
import threading
import time
from pathlib import Path

from playwright.sync_api import sync_playwright

WEB = Path(__file__).resolve().parents[1]
NO_GPU_ARGS = ['--disable-gpu', '--enable-unsafe-swiftshader']
START_MS = 90000
MIRRORS_SHOWN = "[...document.querySelectorAll('.version')].map(v => { const m = v.querySelector('.mirror'); return Boolean(m && !m.hidden); })"
# A key press held this long is a hold, not a tap (app.js FLIP_TAP_MS is 250).
HOLD_S = 0.6
DROPPED_CLIP = 'clips/xiph-johnny-360p.mp4'


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass


def shown(page):
    """Whether each view shows the other's picture over its own: [A, B]."""
    return page.evaluate(MIRRORS_SHOWN)


def main():
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), functools.partial(Quiet, directory=str(WEB)))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    errors = []
    with sync_playwright() as p:
        browser = p.chromium.launch(headless=True, args=NO_GPU_ARGS)
        page = browser.new_page(viewport={'width': 1366, 'height': 900})
        page.on('pageerror', lambda error: errors.append(str(error)))
        page.goto(f'http://127.0.0.1:{server.server_port}/')
        page.wait_for_function("document.querySelector('#session-stats').textContent.includes('fps')", timeout=START_MS)
        # The opening page: A pre-encoded x264, B live at its size and rate: B's bitrate, decode and PSNR
        # compare (A has no encode time); A's own lines stay empty.
        page.wait_for_function("document.querySelectorAll('.version')[1].querySelector('[data-delta=psnr]').textContent.startsWith('vs A: ')", timeout=START_MS)
        deltas = page.evaluate("[...document.querySelectorAll('.version')].map(v => [...v.querySelectorAll('.delta')].map(d => d.textContent))")
        assert all(text == '' for text in deltas[0]), deltas
        assert deltas[1][0].endswith(' %') and deltas[1][1] == '' and deltas[1][3].endswith(' dB'), deltas
        # Flip: a hold of 1 shows A in B's view, released it ends; a tap of 2 keeps B in A's view.
        page.keyboard.down('1'); time.sleep(HOLD_S)
        assert shown(page) == [False, True], shown(page)
        page.keyboard.up('1')
        assert shown(page) == [False, False], shown(page)
        page.keyboard.press('2')
        assert shown(page) == [True, False], shown(page)
        page.keyboard.press('2')
        assert shown(page) == [False, False], shown(page)
        # Wipe: B over A right of the divider; dragging it moves the split.
        page.select_option('#layout', 'wipe')
        assert shown(page)[0] and page.locator('.wipe-divider').first.is_visible()
        divider, viewport = page.locator('.wipe-divider').first.bounding_box(), page.locator('.viewport').first.bounding_box()
        y = divider['y'] + divider['height'] / 2
        page.mouse.move(divider['x'] + divider['width'] / 2, y); page.mouse.down()
        page.mouse.move(viewport['x'] + viewport['width'] * 0.3, y); page.mouse.up()
        clip = page.evaluate("document.querySelector('.mirror').style.clipPath")
        assert clip.startswith('inset(0px 0px 0px 30'), clip
        # The view buttons zoom both views; the chip resets them.
        page.locator('.view-controls button[aria-label$="zoom in"]').first.click()
        page.wait_for_function("[...document.querySelectorAll('.zoom-chip')].every(c => !c.hidden && c.textContent.startsWith('1.5'))", timeout=5000)
        page.locator('.zoom-chip').first.click()
        page.wait_for_function("[...document.querySelectorAll('.zoom-chip')].every(c => c.hidden)", timeout=5000)
        assert page.locator('.view-fullscreen').count() == 2
        page.select_option('#layout', 'side')
        assert shown(page) == [False, False], shown(page)
        # A video file dropped on the page becomes the source.
        data = list((WEB / DROPPED_CLIP).read_bytes())
        page.evaluate("""data => { const dt = new DataTransfer(); dt.items.add(new File([new Uint8Array(data)], 'dropped.mp4', { type: 'video/mp4' }));
          document.querySelector('#versions').dispatchEvent(new DragEvent('drop', { dataTransfer: dt, bubbles: true, cancelable: true })); }""", data)
        page.wait_for_function("document.querySelector('#source-name').textContent === 'dropped.mp4'", timeout=20000)
        page.wait_for_function("/^\\d+ frames compared/.test(document.querySelector('#session-stats').textContent)", timeout=START_MS)
        # Showcases: packet loss puts B over the lossy link on the clip; the analysis one turns on the PSNR map.
        page.get_by_role('button', name='Packet loss + LTR').click()
        page.wait_for_function("document.querySelectorAll('.link-monitor')[1].hidden === false && document.querySelector('#summary').textContent.includes('on the clip')", timeout=START_MS)
        # The delay one: AV1 in both views, the delay in B only, and nothing else apart (the key interval too, matched to x264 before).
        page.get_by_role('button', name='One frame of delay').click()
        page.wait_for_function("document.querySelector('#summary').textContent.includes('with one frame of delay')", timeout=START_MS)
        both = page.evaluate("['.codec-picker', '.preset', '.target-rate', '.gop', '.one-frame-delay'].map(s => [...document.querySelectorAll(s)].map(c => c.value))")
        assert both[0] == ['av1', 'av1'] and all(a == b for a, b in both[:4]) and both[4] == ['0', '1'], both
        page.get_by_role('button', name='Blocks & PSNR map').click()
        page.wait_for_function("document.querySelector('#analysis-toggle').getAttribute('aria-pressed') === 'true'"
                               " && document.querySelector('[data-layer=psnr]').getAttribute('aria-pressed') === 'true'"
                               " && document.querySelectorAll('.frame-badge')[0].textContent.includes('PRE-ENCODED')", timeout=START_MS)
        browser.close()
    server.shutdown()
    assert not errors, errors
    print('compare tools: pass')


if __name__ == '__main__':
    main()
