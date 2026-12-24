"""What the page tests of one frame of delay (one-frame-delay*.py) share: the page with its workers'
messages recorded, waits for what it shows, and the checks of a stream with B frames."""
import argparse
import functools
import http.server
import importlib.util
import tempfile
import threading
import time
from dataclasses import dataclass
from pathlib import Path

from playwright.sync_api import sync_playwright

WEB = Path(__file__).resolve().parents[1]
TIMEOUT_MS = 120000
# Frames compared before each check.
PLAY_TICKS = 40
# A lossy network's loss (%).
LOSS_PERCENT = 3
# A held page is at rest after this many animation frames, and this long, with nothing under way: it writes its numbers every 250 ms.
QUIET_FRAMES, QUIET_MS = 10, 300
# Source ticks from one frame of a 15 fps view to the next.
STEP_15_FPS = 2
# A local file (web/clips), as a visitor would open it.
LOCAL_FILE, LOCAL_FILE_TICKS = 'bbb-tree-360p.mp4', 336
NO_GPU_ARGS = ['--disable-gpu', '--enable-unsafe-swiftshader']
# (Over a link a message's own fields are the picture on screen, its coded frames all `earlier`.)
# Every coded frame each decode worker answered for, by worker (in the order the views start them),
# and what the views show each time that changes.
HOOK = '''window.__workers = []; window.__screen = []; window.__ticks = []; window.__scores = [];
// The views of the comparison, each with the captured frames it has not answered for (`owed`); one with a frame of delay
// answers for its newest only when the next is captured. `__quiet`: for how many animation frames, from
// `__quietFrom` on, none owed more than that and what the views show has not changed.
let views = [], starting = []; window.__quiet = 0;
const Original = Worker;
window.Worker = class extends Original {
  constructor(url, ...rest) {
    super(url, ...rest);
    if (String(url).endsWith('/capture-worker.js')) {
      const own = views = starting;
      starting = [];
      const post = this.postMessage.bind(this);
      this.postMessage = (message, ...transfer) => { if (message.type === 'frame') message.coding.forEach((coding, i) => { own[i].owed += coding; }); post(message, ...transfer); };
      return;
    }
    if (/(decode|original)-worker[.]js$/.test(url)) {
      const view = { owed: 0, held: 0 }, post = this.postMessage.bind(this);
      starting.push(view);
      this.postMessage = (message, ...transfer) => { if (message.type === 'init') view.held = Number(Boolean(message.delayed)); post(message, ...transfer); };
      this.addEventListener('message', ({ data }) => { view.owed -= data?.type === 'frame'; });
    }
    if (!String(url).endsWith('/decode-worker.js')) return;
    const log = [], screen = [], scores = []; window.__scores.push(scores); window.__workers.push(log); window.__screen.push(screen);
    this.addEventListener('message', ({ data }) => {
      if (data?.type === 'ms-ssim') scores.push({ tick: data.tick, picture: data.pictureTick, value: data.value });
      if (data?.type !== 'frame' && data?.type !== 'late') return;
      if (data.link && !data.held) screen.push({ tick: Math.round(data.timestamp * 30 / 1000), picture: data.repeat ? null : data.pictureTick, psnr: data.psnr ?? null, layer: data.spatialId,
        decoded: data.link.framesDecoded, lost: data.link.packetsLost, reports: data.link.lossReports, keyRequests: data.link.keyRequests });
      for (const d of data.link ? data.earlier : [...(data.earlier ?? []), data]) log.push({ tick: Math.round(d.timestamp * 30 / 1000), order: d.order ?? null,
        repeat: Boolean(d.repeat), bytes: d.bytes ?? null, sent: d.packet?.byteLength ?? 0, psnr: d.psnr ?? null, layer: d.spatialId ?? null });
    });
  }
};
const badges = () => [...document.querySelectorAll('.frame-badge')].map(b => b.dataset.tick === undefined ? -1 : +b.dataset.tick);
const watch = () => { const now = badges(), last = window.__ticks.at(-1); const changed = String(now) !== String(last);
  window.__quiet = changed || views.some(view => view.owed > view.held) ? 0 : window.__quiet + 1;
  if (window.__quiet <= 1) window.__quietFrom = performance.now();
  if (now.length && changed) window.__ticks.push(now);
  requestAnimationFrame(watch); };
requestAnimationFrame(watch);'''
TICKS = 'window.__ticks.at(-1)'
LABEL = "document.querySelector('#runtime-label').textContent"
ENDED = "document.querySelector('#session-stats').textContent.includes('video ended')"


@dataclass
class Bench:
    """What a check runs with."""
    browser: object
    page: object
    url: str
    scratch: Path
    #: debug-report.py's own steps: save a report, replay it.
    tools: object
    #: Where to save screenshots, or None.
    shots: Path | None
    #: Errors the pages threw.
    errors: list

    def new_page(self, script=HOOK):
        page = self.browser.new_page(accept_downloads=True, viewport={'width': 1400, 'height': 1000})
        page.on('pageerror', lambda error: self.errors.append(str(error)))
        page.add_init_script(script)
        return page


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *_):
        pass


def debug_report_test():
    """debug-report.py's own steps: save a report, replay it."""
    spec = importlib.util.spec_from_file_location('debug_report_test', Path(__file__).with_name('debug-report.py'))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def play_to(page, tick):
    page.wait_for_function(f'({TICKS} ?? [-1]).every(t => t >= {tick})', timeout=TIMEOUT_MS)


def at_rest(page):
    """Wait until no captured frame is with a worker and what the views show has not changed for a while."""
    page.evaluate('window.__quiet = 0')
    page.wait_for_function(f'window.__quiet >= {QUIET_FRAMES} && performance.now() - window.__quietFrom >= {QUIET_MS}', timeout=TIMEOUT_MS)


def paused_ticks(page):
    """Wait until paused with nothing under way; the views' ticks."""
    page.wait_for_function(f"{LABEL} === 'Paused' && !document.querySelector('#step').disabled", timeout=TIMEOUT_MS)
    at_rest(page)
    return page.evaluate(TICKS)


def ended_ticks(page):
    """Wait until the comparison has ended; the ticks the views end on."""
    page.wait_for_function(ENDED, timeout=TIMEOUT_MS)
    at_rest(page)
    return page.evaluate(TICKS)


def step_to(page, tick):
    """Step forward, to `tick` in both views and no further."""
    page.keyboard.press('ArrowRight')
    page.wait_for_function(f'{TICKS}.every(t => t === {tick})', timeout=TIMEOUT_MS)
    assert paused_ticks(page) == [tick, tick], tick


def restarted(page, change):
    """Make `change`, for which the comparison of two live views restarts, and wait until both show it;
    what the views show is recorded from there."""
    before = page.evaluate('window.__workers.length')
    change()
    page.wait_for_function(f"""(() => {{ const logs = window.__workers.slice({before});
        return logs.length === 2 && {TICKS}.every((tick, i) => logs[i].some(frame => frame.tick === tick)); }})()""", timeout=TIMEOUT_MS)
    page.evaluate('window.__ticks = []')


def open_file(page):
    """Open the local file, as a visitor would, and wait for its comparison to start."""
    starts = page.evaluate('window.__workers.length')
    page.locator('#file').set_input_files(WEB / 'clips' / LOCAL_FILE)
    page.wait_for_function(f"window.__workers.length > {starts}", timeout=TIMEOUT_MS)
    page.evaluate('window.__ticks = []')


def set_loss(page, view, percent):
    page.evaluate(f"(() => {{ const c = document.querySelectorAll('.loss-percent')[{view}]; c.value = {percent}; c.dispatchEvent(new Event('input')); c.dispatchEvent(new Event('change')); }})()")


def worker_log(page, last):
    """What the running comparison's `last`th decode worker from the end answered for (an Original view has none)."""
    return page.evaluate('window.__workers')[-last]


def check_stream(codec, log, step=1):
    """Each tick answered once and in order, packets sent once and out of display order, bytes counted once."""
    ticks = [frame['tick'] for frame in log]
    assert ticks == list(range(ticks[0], ticks[0] + step * len(ticks), step)), (codec, ticks)
    coded = [frame for frame in log if not frame['repeat']]
    orders = [frame['order'] for frame in coded]
    assert len(set(orders)) == len(orders), (codec, orders)
    by_order = sorted(orders)
    assert by_order[-1] - len(orders) <= 1, f'{codec}: a packet is missing: {by_order}'
    if codec in ('av1', 'vp9'):
        assert any(frame['bytes'] != frame['sent'] for frame in coded), f'{codec}: no B frames'
        assert orders == by_order, f'{codec}: packets leave in display order'
    else:
        assert orders != by_order, f'{codec}: no B frames'
        assert all(frame['bytes'] == frame['sent'] for frame in coded), codec
    # The last anchor may have been sent ahead, in the packet of the picture before it.
    settled = coded[:-1] if coded[-1]['bytes'] == coded[-1]['sent'] else coded
    assert sum(frame['bytes'] for frame in settled) <= sum(frame['sent'] for frame in settled), codec
    assert all(frame['psnr'] for frame in log), codec


def advanced(page, *settings):
    """Set controls in the views' Advanced sections as the visitor would, all at once: each of `settings` is (view, selector)
    to tick it, or (view, selector, value) to choose."""
    for_all = [[view, selector, *value] for view, selector, *value in settings]
    page.evaluate("""settings => { for (const [view, selector, value] of settings) {
        const c = document.querySelectorAll(selector)[view];
        if (value === undefined) c.checked = !c.checked; else c.value = value;
        c.dispatchEvent(new Event('change', { bubbles: true })); } }""", for_all)


def run(description, checks):
    """Serve the page and run `checks`, each called with a `Bench`, one after another."""
    parser = argparse.ArgumentParser(description=description.split('\n\n')[0])
    parser.add_argument('--screenshots', type=Path, help='save full-page screenshots here')
    args = parser.parse_args()
    if args.screenshots:
        args.screenshots.mkdir(parents=True, exist_ok=True)
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), functools.partial(Quiet, directory=str(WEB)))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory(prefix='nanocodec-web-test-') as scratch, sync_playwright() as p:
        browser = p.chromium.launch(headless=True, args=NO_GPU_ARGS)
        bench = Bench(browser, None, f'http://127.0.0.1:{server.server_port}/', Path(scratch), debug_report_test(), args.screenshots, [])
        bench.page = bench.new_page()
        for check in checks:
            start = time.monotonic()
            check(bench)
            print(f'({time.monotonic() - start:.0f} s)', flush=True)
        browser.close()
    server.shutdown()
    assert not bench.errors, bench.errors
    print('pass')
