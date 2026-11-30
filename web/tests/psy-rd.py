#!/usr/bin/env python3
"""Each live view's "Psychovisual RD" control reaches its encoder.

The control (Off and three strengths) is in each live view's Advanced section,
with its explanation as the tooltip, and is Off by default. Two live views
(`?views=live`) run with the first at strength 2 and the second Off until
FRAMES_BEFORE_PAUSE frames, pause and save the debug report. Checks:

- each view's rate line shows its setting ("psy-rd 2" / "psy-rd off");
- every live view's configuration in the report carries its strength, and the
  view's CLI command has `--psy-rd 2` exactly where it is on;
- each encode worker was created with that strength (its init message);
- the report replays natively with zero mismatches (tools/web/replay-debug-report.py
  passes `--psy-rd` when the view had it), so the WASM streams are the native
  encoder's with and without the setting.

  NC_NANOCODEC_BIN=path/to/nanocodec python3 web/tests/psy-rd.py
"""
import functools
import http.server
import json
import os
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

from playwright.sync_api import sync_playwright

WEB = Path(__file__).resolve().parents[1]
REPO = WEB.parent
FRAMES_BEFORE_PAUSE = 20
#: The strength the first view is set to; the second stays Off.
STRENGTH = 2
COMPARED = "parseInt(document.querySelector('#session-stats').textContent)"
HOOK = '''window.__encoderInits = [];
const OriginalWorker = Worker;
window.Worker = class extends OriginalWorker {
  postMessage(message, ...rest) {
    if (message && message.type === 'init' && message.config) window.__encoderInits.push(message.config.psyRd);
    return super.postMessage(message, ...rest);
  }
};'''


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *_):
        pass


def report(page, path: Path) -> dict:
    """Pause after some frames, save the debug report to `path`, and return its JSON block."""
    page.wait_for_function(f'{COMPARED} >= {FRAMES_BEFORE_PAUSE}', timeout=120000)
    page.locator('#pause').click()
    page.wait_for_function("document.querySelector('#runtime-label').textContent === 'Paused'", timeout=30000)
    page.wait_for_timeout(1000)
    page.locator('details.more > summary').click()
    page.locator('#debug-report').click()
    with page.expect_download() as download:
        page.locator('#debug-download').click()
    download.value.save_as(path)
    text = path.read_text()
    start = text.rfind('```json') + len('```json')
    return json.loads(text[start:text.index('\n```', start)])


def run(port, path: Path) -> dict:
    with sync_playwright() as p:
        browser = p.chromium.launch(headless=True, args=['--autoplay-policy=no-user-gesture-required'])
        page = browser.new_page()
        errors = []
        page.on('pageerror', lambda error: errors.append(str(error)))
        page.add_init_script(HOOK)
        page.goto(f'http://127.0.0.1:{port}/?views=live')
        for summary in page.locator('details.advanced > summary').all():
            summary.click()
        controls = page.locator('.psy-rd').all()
        assert len(controls) == 2 and all(c.input_value() == '0' for c in controls), 'psy-rd is off by default'
        assert all('psy-rd' in c.locator('xpath=..').get_attribute('title') for c in controls)
        page.wait_for_function(f'{COMPARED} >= 1', timeout=120000)
        controls[0].select_option(str(STRENGTH))
        page.wait_for_timeout(500)
        state = report(page, path)
        page.wait_for_function("[...document.querySelectorAll('.reproduce .cli')].every(c => c.textContent)", timeout=10000)
        commands = page.locator('.reproduce .cli').all_text_contents()
        rate_lines = page.locator('.rate-status').all_text_contents()
        inits = page.evaluate('window.__encoderInits')
        browser.close()
    assert not errors, errors
    live = [view for view in state['views'] if view['config']['source'] == 'live']
    assert [view['config']['psyRd'] for view in live] == [STRENGTH, 0], [v['config'] for v in state['views']]
    assert [f'--psy-rd {STRENGTH} ' in command for command in commands] == [True, False], commands
    assert [f'psy-rd {STRENGTH}' in line for line in rate_lines] == [True, False], rate_lines
    assert 'psy-rd off' in rate_lines[1], rate_lines
    # The first view's encoder was re-created with the strength.
    assert STRENGTH in inits and inits[0] == 0, inits
    return {'views': len(live), 'encoder_inits': inits}


def main():
    assert os.environ.get('NC_NANOCODEC_BIN'), 'set NC_NANOCODEC_BIN to a native nanocodec build of this tree'
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), functools.partial(Quiet, directory=str(WEB)))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with tempfile.TemporaryDirectory(prefix="nanocodec-web-test-") as scratch:
            path = Path(scratch) / 'psy-rd.md'
            result = run(server.server_port, path)
            replay = subprocess.run([sys.executable, str(REPO / 'tools/web/replay-debug-report.py'), str(path)],
                                    capture_output=True, text=True)
            assert replay.returncode == 0, replay.stdout[-2000:] + replay.stderr[-2000:]
    finally:
        server.shutdown()
    print(json.dumps({'status': 'pass', **result, 'replay': replay.stdout.splitlines()[-1]}))


if __name__ == '__main__':
    main()
