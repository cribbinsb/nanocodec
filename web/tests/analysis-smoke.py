#!/usr/bin/env python3
"""Headless Chromium smoke of the analysis mode (analysis-view.js), after
tools/web/build.sh: the default page has no analysis elements; switching
analysis on loads the analysis module (pkg/analysis/) without restarting the
comparison, draws the overlay and fills the statistics of the H.264 and AV1
views and of an AV2 view and the line comparing the two views, zooms both
views together and shows a block's record on hover; switching it off restores
the page.

Switching keeps the session (app.js, pipeline.js `switchDecoders`), in every
case: paused or playing, a sample clip or the webcam, a live encode or a
pre-encoded stream. Paused stays paused on the same instant (both views' ticks
and the frame count unchanged), with the overlay drawn; playing goes on from
where it was (the count keeps rising, the ticks do not go back); live encoders
are never re-created. A paused switch shows bit-identical pictures (the new
decoders decode the same stream again)."""
import functools
import http.server
import threading
from pathlib import Path

from playwright.sync_api import sync_playwright

web = Path(__file__).resolve().parents[1]
# Frames a playing comparison must deliver after a switch to count as going on.
FRAMES_AFTER_SWITCH = 5
# Time for the frames in flight at a pause to land before its instant is read (ms).
SETTLE_MS = 1000

# Records which workers the page starts (an encoder re-created would be a restart).
WORKER_HOOK = '''window.workerScripts = [];
  const Original = Worker;
  window.Worker = class extends Original {
    constructor(url, ...args) { super(url, ...args); window.workerScripts.push(String(url).split('/').pop()); }
  };'''
STATE = r'''() => ({
  ticks: [...document.querySelectorAll('.frame-badge')].map(b => +b.dataset.tick),
  compared: +(document.querySelector('#session-stats').textContent.match(/(\d+) frames compared/)?.[1] ?? -1),
  label: document.querySelector('#runtime-label').textContent,
  videoPaused: document.querySelector('#input-video').paused,
  encoders: window.workerScripts.filter(s => s === 'encode-worker.js').length,
  decoders: window.workerScripts.filter(s => s === 'decode-worker.js').length,
  // A checksum of each view's picture (the CPU display draws it 2D at its own size).
  pictures: [...document.querySelectorAll('.viewport canvas:not(.analysis-layer)')].map(c =>
    c.getContext('2d').getImageData(0, 0, c.width, c.height).data.reduce((h, v) => (h * 31 + v) >>> 0, 7)),
})'''
DRAWN = """[...document.querySelectorAll('.analysis-layer')].every(c => !c.hidden &&
  c.getContext('2d').getImageData(0, 0, c.width, c.height).data.some((v, i) => i % 4 === 3 && v))"""
LIVE = "document.querySelector('#runtime-label').textContent === 'Encoding + decoding live'"


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *_):
        pass


def state(page):
    return page.evaluate(STATE)


def wait_running(page, frames=FRAMES_AFTER_SWITCH):
    """Wait until the comparison is live and has compared `frames` more frames."""
    page.wait_for_function(LIVE, timeout=60000)
    page.wait_for_function("document.querySelector('#session-stats').textContent.includes('fps')", timeout=60000)
    start = state(page)['compared']
    page.wait_for_function(f"+(document.querySelector('#session-stats').textContent.match(/(\\d+) frames compared/)?.[1] ?? -1) >= {start + frames}", timeout=60000)


def toggle_analysis(page, on):
    """Click the analysis switch and wait until the decoders have switched."""
    page.locator('.analysis-toggle').click()
    page.wait_for_function("document.querySelector('#runtime-label').textContent !== 'Switching decoders…'", timeout=60000)
    if on:
        page.wait_for_function("[...document.querySelectorAll('.analysis-stats')].every(s => s.querySelector('table'))", timeout=60000)
        page.wait_for_function(DRAWN, timeout=10000)
    else:
        page.wait_for_function("[...document.querySelectorAll('.analysis-layer')].every(c => c.hidden)", timeout=10000)


def pause(page):
    page.locator('#pause').click()
    page.wait_for_function("document.querySelector('#runtime-label').textContent === 'Paused'", timeout=30000)
    page.wait_for_timeout(SETTLE_MS)


def resume(page):
    page.locator('#pause').click()
    wait_running(page)


def check_paused_switch(page, case, on):
    """Paused: the switch keeps the same instant, count and pause state."""
    before = state(page)
    toggle_analysis(page, on)
    after = state(page)
    assert after['label'] == 'Paused' and after['videoPaused'], (case, after)
    assert after['ticks'] == before['ticks'], (case, before, after)
    assert after['compared'] == before['compared'], (case, before, after)
    assert after['pictures'] == before['pictures'], (case, before, after)
    assert after['encoders'] == before['encoders'], (case, before, after)
    # Every view's decoder was replaced.
    assert after['decoders'] == before['decoders'] + 2, (case, before, after)
    assert page.locator('#pause').text_content() == 'Resume', case


def check_playing_switch(page, case, on):
    """Playing: the switch goes on from the instant on screen, encoders kept."""
    before = state(page)
    toggle_analysis(page, on)
    wait_running(page)
    after = state(page)
    assert after['compared'] >= before['compared'] + FRAMES_AFTER_SWITCH, (case, before, after)
    assert all(a >= b for a, b in zip(after['ticks'], before['ticks'])), (case, before, after)
    assert after['encoders'] == before['encoders'], (case, before, after)


def check_switch_cases(page, case):
    """Paused on, paused off, then playing on, playing off, ending with analysis off and playing."""
    pause(page)
    check_paused_switch(page, f'{case} paused', True)
    check_paused_switch(page, f'{case} paused', False)
    resume(page)
    check_playing_switch(page, f'{case} playing', True)
    check_playing_switch(page, f'{case} playing', False)


server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), functools.partial(Quiet, directory=str(web)))
threading.Thread(target=server.serve_forever, daemon=True).start()
errors = []
try:
    with sync_playwright() as p:
        browser = p.chromium.launch(headless=True, args=['--use-fake-device-for-media-stream', '--use-fake-ui-for-media-stream'])
        page = browser.new_page(viewport={'width': 1400, 'height': 1000})
        page.on('pageerror', lambda error: errors.append(str(error)))
        page.add_init_script(WORKER_HOOK)
        page.goto(f'http://127.0.0.1:{server.server_port}/?display=cpu')
        # The default comparison (A: H.264, B: AV1) runs; no analysis element exists yet.
        wait_running(page)
        assert page.evaluate("document.querySelectorAll('.analysis-layer, .analysis-stats').length") == 0
        assert page.evaluate("[...document.querySelectorAll('.viewport')].map(v => v.querySelectorAll('canvas').length)") == [1, 1]
        # Sample clip, two live encodes: every switch keeps the session.
        check_switch_cases(page, 'clip live')
        assert any('/pkg/analysis/' in n for n in page.evaluate("performance.getEntriesByType('resource').map(e => e.name)"))
        # On again for the overlay checks: statistics, difference line, zoom, hover.
        toggle_analysis(page, True)
        page.wait_for_function("document.querySelector('.analysis-difference').textContent.includes('mean by area')", timeout=10000)
        page.locator('.analysis-zoom [data-zoom="in"]').click()
        page.wait_for_timeout(100)
        transforms = page.evaluate("[...document.querySelectorAll('.viewport')].map(v => v.querySelector('canvas').style.transform)")
        assert all('scale(2)' in t for t in transforms), transforms
        box = page.locator('.viewport').first.bounding_box()
        page.mouse.move(box['x'] + box['width'] / 2, box['y'] + box['height'] / 2)
        page.wait_for_function("!document.querySelector('.analysis-tip').hidden", timeout=5000)
        assert 'QP' in page.locator('.analysis-tip').first.text_content()
        # Every codec's views are analysed: an AV2 view fills its statistics too.
        page.locator('.codec-picker').nth(1).select_option('av2')
        page.wait_for_function("document.querySelectorAll('.analysis-stats')[1].textContent.includes('Prediction')", timeout=60000)
        # Off: the overlay hides and the pictures are unzoomed.
        toggle_analysis(page, False)
        assert page.evaluate("[...document.querySelectorAll('.viewport')].every(v => !v.querySelector('canvas').style.transform)")
        # Sample clip, B a pre-encoded stream (its decoder re-decodes from the stream's last key).
        page.locator('.source-picker').nth(1).select_option('reference')
        page.wait_for_function("document.querySelectorAll('.frame-badge')[1].textContent.includes('PRE-ENCODED')", timeout=60000)
        wait_running(page)
        check_switch_cases(page, 'clip reference')
        page.locator('.source-picker').nth(1).select_option('live')
        # The webcam (Chromium's fake camera), two live encodes.
        page.locator('[data-source="camera"]').click()
        page.locator('#start').click()
        wait_running(page)
        check_switch_cases(page, 'webcam live')
        browser.close()
finally:
    server.shutdown()
assert not errors, errors
print('analysis smoke: pass')
