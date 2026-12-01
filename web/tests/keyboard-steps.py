#!/usr/bin/env python3
"""Keyboard shortcuts step the paused comparison frame by frame, and a setting
changed while paused leaves it paused (app.js "Stepping and seeking", shortcuts.js).

Headless Chromium on the opening comparison (A: the pre-encoded x264 stream, B:
nanocodec H.264 live matched to it; both 30 fps, so one frame is one tick). Checks:

- K pauses; → and . move both views exactly one frame on, ← and , one back;
  Shift+→ / ] ten on, Shift+← / [ ten back; Home back to the start (frame 1: the live
  encoder shows frame 0 only with frame 1), still paused;
- a step back (which codes the stream again from its start) shows the same
  pictures as before: each view's decoded frame at that tick has the same coded
  size and PSNR, and so does the frame after it;
- → while playing pauses; Space plays again;
- arrows typed in a number input do not step; ? shows the key list;
- a setting changed while paused (B's preset) restarts the encoders with it and
  shows the paused frame again, paused; changed while playing, it keeps playing;
- no page error and no failure notice.

  python3 web/tests/keyboard-steps.py
"""
import functools
import http.server
import json
import threading
import time
from pathlib import Path

from playwright.sync_api import sync_playwright

WEB = Path(__file__).resolve().parents[1]
TIMEOUT_MS = 120000
# Frames the comparison plays before the first pause.
PLAY_TICKS = 15
# The views count as settled once their ticks have not moved for this long (s).
STABLE_S = 0.8
# How long a paused comparison is watched for not moving on (s).
STILL_S = 2.0
# Every decode worker's decoded frames: worker serial, source tick, coded bytes, PSNR.
HOOK = '''window.__starts = 0; window.__inits = []; window.__decoded = [];
let serial = 0;
const Original = Worker;
window.Worker = class extends Original {
  constructor(url, ...rest) {
    super(url, ...rest);
    const name = String(url);
    if (name.endsWith('/capture-worker.js')) window.__starts++;
    if (name.endsWith('/decode-worker.js')) {
      const worker = ++serial;
      this.addEventListener('message', ({ data }) => {
        if (data?.type !== 'frame' || data.held || data.repeat) return;
        window.__decoded.push({ worker, tick: Math.round(data.timestamp * 30 / 1000), bytes: data.packet?.byteLength ?? null, psnr: data.psnr });
      });
    }
  }
  postMessage(message, ...rest) {
    if (message && message.type === 'init' && message.config) window.__inits.push(message.config);
    return super.postMessage(message, ...rest);
  }
};'''
TICKS = "[...document.querySelectorAll('.frame-badge')].map(b => b.dataset.tick === undefined ? -1 : +b.dataset.tick)"
LABEL = "document.querySelector('#runtime-label').textContent"


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *_):
        pass


def main():
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), functools.partial(Quiet, directory=str(WEB)))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    errors, steps = [], []
    try:
        with sync_playwright() as p:
            browser = p.chromium.launch(headless=True)
            page = browser.new_page(viewport={'width': 1400, 'height': 1000})
            page.on('pageerror', lambda error: errors.append(str(error)))
            page.add_init_script(HOOK)
            page.goto(f'http://127.0.0.1:{server.server_port}/')
            page.wait_for_function(f'{TICKS}.every(t => t >= {PLAY_TICKS})', timeout=TIMEOUT_MS)

            def paused_tick():
                """Wait until paused with both views on one tick that stays put; that tick."""
                page.wait_for_function(f"{LABEL} === 'Paused'", timeout=TIMEOUT_MS)
                deadline, last, since = time.monotonic() + TIMEOUT_MS / 1000, None, time.monotonic()
                while time.monotonic() < deadline:
                    ticks = page.evaluate(TICKS)
                    if ticks != last:
                        last, since = ticks, time.monotonic()
                    elif ticks[0] == ticks[1] and time.monotonic() - since >= STABLE_S:
                        assert page.evaluate(LABEL) == 'Paused'
                        return ticks[0]
                    page.wait_for_timeout(100)
                raise AssertionError(f'views never settled: {last}')

            def decoded(tick):
                """The newest comparison's two decoded frames of `tick`: [(bytes, psnr)] by worker."""
                rows = page.evaluate(f'window.__decoded.filter(r => r.tick === {tick})')
                newest = sorted({r['worker'] for r in rows})[-2:]
                return [next((r['bytes'], round(r['psnr'], 4)) for r in reversed(rows) if r['worker'] == w) for w in newest]

            def press(key, expected):
                page.keyboard.press(key)
                shown = paused_tick()
                steps.append([key, shown])
                assert shown == expected, (key, shown, expected)
                return shown

            page.keyboard.press('k')
            start = paused_tick()
            before = {start: decoded(start)}
            tick = press('ArrowRight', start + 1)
            before[tick] = decoded(tick)
            tick = press('.', tick + 1)
            # Back: the comparison codes the stream again from its start; same pictures.
            starts = page.evaluate('window.__starts')
            tick = press('ArrowLeft', tick - 1)
            assert page.evaluate('window.__starts') == starts + 1, 'a step back restarts once'
            assert decoded(tick) == before[tick], (tick, decoded(tick), before[tick])
            tick = press(',', tick - 1)
            assert decoded(tick) == before[tick], (tick, decoded(tick), before[tick])
            tick = press('Shift+ArrowRight', tick + 10)
            tick = press(']', tick + 10)
            tick = press('[', tick - 10)
            tick = press('Shift+ArrowLeft', tick - 10)
            # Home: the first instant both views show (a live encoder shows frame 0 with frame 1).
            tick = press('Home', 1)
            tick = press('ArrowRight', 2)
            # Keys typed in a field are the field's.
            page.locator('.target-rate').nth(1).focus()
            page.keyboard.press('ArrowRight')
            page.wait_for_timeout(STILL_S * 1000)
            assert page.evaluate(TICKS) == [tick, tick], 'an arrow in a number input stepped'
            page.evaluate('document.activeElement.blur()')
            assert page.locator('#keys-help').is_hidden()
            page.keyboard.press('?')
            assert page.locator('#keys-help').is_visible() and 'Space' in page.locator('#keys-help').inner_text()
            page.keyboard.press('?')
            assert page.locator('#keys-help').is_hidden()
            # The Keys button beside Pause opens the same panel.
            page.locator('#keys').click()
            assert page.locator('#keys-help').is_visible() and page.locator('#keys').get_attribute('aria-expanded') == 'true'
            page.locator('#keys').click()
            assert page.locator('#keys-help').is_hidden()
            page.evaluate('document.activeElement.blur()')
            # A setting changed while paused: re-encoded with it, back on the same frame, paused.
            tick = press(']', tick + 10)
            starts = page.evaluate('window.__starts')
            page.locator('.preset').nth(1).select_option('fast')
            page.evaluate('document.activeElement.blur()')
            page.wait_for_function(f'window.__starts > {starts}', timeout=TIMEOUT_MS)
            assert paused_tick() == tick
            assert page.evaluate('window.__inits.at(-1).preset') == 'fast', page.evaluate('window.__inits.at(-1)')
            page.wait_for_timeout(STILL_S * 1000)
            assert page.evaluate(TICKS) == [tick, tick] and page.evaluate(LABEL) == 'Paused', 'the paused comparison moved on'
            # Space plays; → while playing pauses.
            page.keyboard.press(' ')
            page.wait_for_function(f'{TICKS}.every(t => t > {tick + 3})', timeout=TIMEOUT_MS)
            page.keyboard.press('ArrowRight')
            playing_paused = paused_tick()
            assert playing_paused > tick + 3
            # A setting changed while playing: it keeps playing.
            page.keyboard.press('k')
            page.wait_for_function(f"{LABEL} !== 'Paused'", timeout=TIMEOUT_MS)
            starts = page.evaluate('window.__starts')
            page.locator('.preset').nth(1).select_option('medium')
            page.wait_for_function(f'window.__starts > {starts}', timeout=TIMEOUT_MS)
            page.wait_for_function(f'{TICKS}.every(t => t >= 5)', timeout=TIMEOUT_MS)
            assert page.evaluate(LABEL) != 'Paused'
            assert not page.locator('#notice').is_visible(), page.locator('#notice').inner_text()
            browser.close()
    finally:
        server.shutdown()
    assert not errors, errors
    print(json.dumps({'status': 'pass', 'steps': steps}))


if __name__ == '__main__':
    main()
