#!/usr/bin/env python3
"""The end of a local file that the browser cannot decode frame by frame, with and without one frame of
delay, in headless Chromium, after tools/web/build.sh.

  python3 web/tests/one-frame-delay-sampled.py
"""
from delay_page import (
    ENDED, HOOK, LABEL, LOCAL_FILE_TICKS, STEP_15_FPS, TIMEOUT_MS, ended_ticks, open_file, paused_ticks, play_to, run,
    step_to, worker_log,
)


def check_sampled_file(bench):
    """A local file in a browser that cannot decode it frame by frame, so the playing video is sampled: held at its end,
    Play and Step both end the comparison, with and without a frame of delay, and it then plays again from its start."""
    url = bench.url
    page = bench.new_page(HOOK + 'delete window.VideoDecoder;')
    for delay in (0, 1):
        for key in ('k', 'ArrowRight'):
            page.goto(f'{url}?codec=h264&preset=fast&size=640x360&fps=15&kbps=300&delay={delay}')
            play_to(page, 0)
            open_file(page)
            play_to(page, LOCAL_FILE_TICKS - 30)
            page.keyboard.press('k')
            tick = paused_ticks(page)[1]
            # Step to the last frame both show, then once more, or play.
            while tick < LOCAL_FILE_TICKS - STEP_15_FPS:
                tick += STEP_15_FPS
                step_to(page, tick)
            page.keyboard.press(key)
            ends = ended_ticks(page)
            assert ends == [tick, tick], (delay, key, ends)
            ticks = [frame['tick'] for frame in worker_log(page, 1)]
            assert ticks == sorted(set(ticks)) and ticks[-1] == tick, (delay, key, ticks[-5:])
        starts = page.evaluate('window.__workers.length')
        page.keyboard.press('k')
        page.wait_for_function(f'window.__workers.length > {starts} && (window.__workers.at(-1).length ?? 0) > 5', timeout=TIMEOUT_MS)
        assert worker_log(page, 1)[0]['tick'] < 30 and page.evaluate("document.querySelector('video').currentTime") < 5, 'plays again from the start'
        # The other way to be held there: the video itself has run to its end.
        page.wait_for_function("document.querySelector('video').currentTime > 10.9", timeout=TIMEOUT_MS)
        page.evaluate("(() => { const v = document.querySelector('video'); v.addEventListener('ended', () => document.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', code: 'KeyK', bubbles: true })), { once: true }); })()")
        page.wait_for_function(f"{ENDED} || {LABEL} === 'Paused'", timeout=TIMEOUT_MS)
        if not page.evaluate(ENDED):
            shown = paused_ticks(page)
            page.keyboard.press('k')
            ends = ended_ticks(page)
            assert ends[1] >= shown[1], (shown, ends)
            print(f'sampled file, delay {delay}: paused as the video ended, then played: pass', flush=True)
        print(f'sampled file, delay {delay}: Play and Step end it: pass', flush=True)
    page.close()


if __name__ == '__main__':
    run(__doc__, [check_sampled_file])
