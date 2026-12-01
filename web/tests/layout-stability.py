#!/usr/bin/env python3
"""Headless Chromium check that the demo page's live elements hold still while
it plays (after tools/web/build.sh): nothing may move or change size because
only its text changed (the frame count, a metric, a statistics column, a link
chip). A statistics table that re-fits its columns to each frame's numbers, or a
line that wraps one frame and not the next, makes the page jiggle.

Each scenario plays a comparison for a few hundred frames with analysis on (and
an RTP link with loss in one), samples the bounding box of every live element
many times a second, and fails if any element's left or top edge (and for boxes
such as chips, badges and table cells, also its right or bottom edge) moves by
more than TOLERANCE_PX once the page has settled.

  python3 web/tests/layout-stability.py
  python3 web/tests/layout-stability.py --frames 120     # quicker
"""
import argparse
import functools
import http.server
import threading
import time
from pathlib import Path

from playwright.sync_api import sync_playwright

WEB = Path(__file__).resolve().parents[1]
TOLERANCE_PX = 1
SAMPLE_MS = 40
# Frames shown with analysis on before sampling starts (the page fills in its first numbers).
SETTLE_FRAMES = 60
STALL_S = 60
# Live elements, and which edges must hold still: the whole box ('box'), the
# left and top edge ('text': left-aligned text whose width follows it), or the
# right and top edge ('right': right-aligned text).
TRACKED = {
    '.version': 'box', '.viewport': 'box', '.frame-badge': 'box', '.zoom-chip': 'box',
    '.metric': 'box', '.metric b': 'text', '.metric small': 'text',
    '.rate-status': 'box', '.history': 'box', '.history-max': 'right', '.frame-count': 'text',
    '.version-bottom': 'box', '.reproduce': 'box', '.download': 'box',
    '.link-monitor': 'box', '.link-stat': 'box', '.link-timeline': 'box',
    '.analysis-stats': 'box', '.analysis-stats th': 'box', '.analysis-stats td': 'box', '.analysis-note': 'box',
    '.analysis-difference': 'box', '.analysis-psnr-scale': 'box', '.analysis-psnr-scale output': 'text',
    '.analysis-tip': 'text',
    '#session-stats': 'right', '#source-name': 'text', '.session-row': 'box', '#runtime-label': 'text',
    '.view-tools': 'box', '#analysis': 'box', '#versions': 'box',
}
# Records the extremes of each tracked element's edges while `window.layoutWatch.on`.
WATCHER = '''(tracked) => {
  const TEXTS_KEPT = 4;
  const watch = window.layoutWatch = { on: true, edges: {}, samples: 0 };
  // Each element is followed by identity, numbered in the order first seen: one
  // removed and made again is a new element, not a move of the old one.
  const ids = new WeakMap();
  let nextId = 0;
  const sample = () => {
    if (!watch.on) return;
    watch.samples++;
    for (const [selector, kind] of Object.entries(tracked)) {
      document.querySelectorAll(selector).forEach(element => {
        const r = element.getBoundingClientRect();
        if (!r.width && !r.height) return;
        if (!ids.has(element)) ids.set(element, nextId++);
        const key = `${selector} #${ids.get(element)}`, top = r.top + scrollY, left = r.left + scrollX;
        const edges = { left, top, right: left + r.width, bottom: top + r.height };
        const seen = watch.edges[key] ??= { kind, texts: [], ...Object.fromEntries(
          Object.entries(edges).map(([edge, value]) => [edge, [value, value]])) };
        let grew = false;
        for (const [edge, value] of Object.entries(edges)) {
          grew ||= value < seen[edge][0] || value > seen[edge][1];
          seen[edge][0] = Math.min(seen[edge][0], value); seen[edge][1] = Math.max(seen[edge][1], value);
        }
        // The text at each new extreme, to show what moved it.
        if ((grew || !seen.texts.length) && seen.texts.length < TEXTS_KEPT) seen.texts.push(element.textContent.trim().slice(0, 80));
      });
    }
    setTimeout(sample, ''' + str(SAMPLE_MS) + ''');
  };
  sample();
}'''

# Software rendering only: a page test never touches the machine's GPU (a driver fault took the PC down, 2026-12-01).
NO_GPU_ARGS = ['--disable-gpu', '--enable-unsafe-swiftshader']


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass


def compared(page):
    text = page.locator('#session-stats').text_content()
    return int(text.split(' ')[0]) if text.split(' ')[0].isdigit() else 0


def wait_frames(page, frames):
    target, last, progress = compared(page) + frames, -1, time.monotonic()
    while (now := compared(page)) < target:
        if now != last:
            last, progress = now, time.monotonic()
        elif time.monotonic() - progress > STALL_S:
            raise AssertionError(f'no frame for {STALL_S} s ({now} compared)')
        time.sleep(0.2)


def moved(edges):
    """The edges of one element that moved more than TOLERANCE_PX, with their range."""
    checked = {'box': ('left', 'top', 'right', 'bottom'), 'text': ('left', 'top'), 'right': ('right', 'top')}[edges['kind']]
    return {edge: round(edges[edge][1] - edges[edge][0], 1) for edge in checked if edges[edge][1] - edges[edge][0] > TOLERANCE_PX}


def run(browser, base, name, query, viewport, frames, setup=None):
    page = browser.new_page(viewport=viewport)
    errors = []
    page.on('pageerror', lambda error: errors.append(str(error)))
    page.goto(f'{base}/{query}')
    page.wait_for_function("document.querySelector('#session-stats').textContent.includes('fps')", timeout=STALL_S * 1000)
    if setup:
        setup(page)
    page.locator('.analysis-toggle').click()
    page.wait_for_function("[...document.querySelectorAll('.analysis-stats')].every(s => s.textContent)", timeout=STALL_S * 1000)
    page.locator('[data-layer="psnr"]').click()
    # Settled: the first numbers, the first statistics and the PSNR map are in.
    wait_frames(page, SETTLE_FRAMES)
    # A block's record pinned at the centre of view A, as a visitor taps one.
    box = page.locator('.viewport').first.bounding_box()
    page.mouse.click(box['x'] + box['width'] / 2, box['y'] + box['height'] / 2)
    page.evaluate(WATCHER, TRACKED)
    wait_frames(page, frames)
    watch = page.evaluate('window.layoutWatch.on = false, window.layoutWatch')
    page.close()
    failures = {key: (edges['texts'], moved(edges)) for key, edges in watch['edges'].items() if moved(edges)}
    print(f'{name}: {watch["samples"]} samples of {len(watch["edges"])} elements over {frames} frames, {len(failures)} moved')
    for key, (texts, edges) in failures.items():
        print(f'  {key} {edges}: ' + ' | '.join(texts))
    assert not errors, errors
    return failures


def lossy_link(page):
    """View B over RTP through the lossy network (link-panel.js), which restarts the comparison."""
    page.locator('.version').nth(1).locator('[data-link="lossy"]').click()
    page.wait_for_function("document.querySelectorAll('.link-monitor:not([hidden]) .link-stat').length > 0", timeout=STALL_S * 1000)


def other_codecs(page):
    """VVC and VP9 (another MV precision and share vocabulary) on a motion-heavy clip: each change restarts."""
    clip = page.evaluate("[...document.querySelectorAll('#clip optgroup')].find(g => g.label === 'Motion').querySelector('option').value")
    page.select_option('#clip', clip)
    for view, codec in ((0, 'vvc'), (1, 'vp9')):
        page.locator('.version').nth(view).locator('.codec-picker').select_option(codec)
    page.wait_for_function("document.querySelector('#summary').textContent.includes('VVC')")
    page.wait_for_function("document.querySelector('#session-stats').textContent.includes('fps')", timeout=STALL_S * 1000)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    parser.add_argument('--frames', type=int, default=300, help='frames compared while sampling, per scenario')
    args = parser.parse_args()
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), functools.partial(Quiet, directory=str(WEB)))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base = f'http://127.0.0.1:{server.server_port}'
    failed = {}
    with sync_playwright() as p:
        browser = p.chromium.launch(headless=True, args=NO_GPU_ARGS)
        desktop, phone = {'width': 1440, 'height': 1000}, {'width': 390, 'height': 844}
        scenarios = [
            ('opening page (x264 stream vs live H.264)', '', desktop, None),
            ('live H.264 vs AV1, B over lossy RTP', '?views=live', desktop, lossy_link),
            ('phone width, live H.264 vs AV1', '?views=live', phone, None),
            ('live VVC vs VP9, a motion clip', '?views=live', desktop, other_codecs),
        ]
        for name, query, viewport, setup in scenarios:
            failed.update({f'{name}: {key}': value for key, value in run(browser, base, name, query, viewport, args.frames, setup).items()})
        browser.close()
    server.shutdown()
    assert not failed, f'{len(failed)} live elements moved'
    print('layout stability: no live element moved')


if __name__ == '__main__':
    main()
