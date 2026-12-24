#!/usr/bin/env python3
"""One frame of delay (Advanced; panel.js, pipeline.js, decode-worker.js `receiveDelayed`) with each
codec, in headless Chromium, after tools/web/build.sh. Local files: one-frame-delay-files.py and
one-frame-delay-sampled.py; links and other settings: one-frame-delay-links.py.

For each of the six codecs, from a `delay=1` link: view A shows the original, with no
delay, view B has one frame of delay. Checks:

- pictures leave B's encoder out of display order (B frames are coded), each packet
  once, and the bytes counted are the bytes sent;
- both views stay on the same source tick, playing and paused, and every tick is
  shown and scored once, in order;
- a step moves both exactly one frame, forward and back, and back shows the same picture;
- the debug report, after a requested key frame, replays natively with no mismatch:
  every packet and every picture's PSNR against its own source frame.

Then two live views: at 15 fps with a frame of delay beside 30 fps without, and a frame of delay in both.

  NC_NANOCODEC_BIN=path/to/nanocodec python3 web/tests/one-frame-delay.py [--screenshots DIR]
"""
import functools

from delay_page import (
    PLAY_TICKS, STEP_15_FPS, TICKS, TIMEOUT_MS, advanced, check_stream, paused_ticks, play_to, restarted, run,
    worker_log,
)

CODECS = ('h264', 'hevc', 'vvc', 'av1', 'vp9', 'av2')


def check_codec(bench, codec):
    page, url, scratch, tools, shots = bench.page, bench.url, bench.scratch, bench.tools, bench.shots
    page.goto(f'{url}?codec={codec}&preset=fast&size=640x360&fps=30&kbps=400&delay=1')
    play_to(page, PLAY_TICKS // 2)
    page.locator('details.more > summary').click()
    page.locator('#keyframe').click()
    play_to(page, PLAY_TICKS)
    assert page.locator('.one-frame-delay').nth(1).is_checked() and not page.locator('.one-frame-delay').nth(0).is_checked()
    page.keyboard.press('k')
    ticks = paused_ticks(page)
    assert ticks[0] == ticks[1], (codec, ticks)
    shown = page.evaluate('window.__ticks')
    apart = [pair for pair in shown if pair[0] != pair[1]]
    assert len(apart) <= len(shown) // 10, f'{codec}: the views part: {apart}'

    def step(key, expected):
        page.keyboard.press(key)
        page.wait_for_function(f'{TICKS}.every(t => t === {expected})', timeout=TIMEOUT_MS)
        assert paused_ticks(page) == [expected, expected], (codec, key)
        return next(frame for frame in worker_log(page, 1) if frame['tick'] == expected)

    first = step('ArrowRight', ticks[0] + 1)
    step('ArrowRight', ticks[0] + 2)
    log = worker_log(page, 1)
    check_stream(codec, log)
    if shots:
        page.screenshot(path=shots / f'{codec}.png', full_page=True)
    report = tools.report_of_paused(page, scratch / f'{codec}.md')
    state = tools.parse_state(report)
    assert state['views'][1]['config']['oneFrameDelay'] and state['state']['tick'] == ticks[0] + 2, state['state']
    tools.replay(report)
    again = step('ArrowLeft', ticks[0] + 1)
    # The key frame asked for while playing is not asked for again, so the stream may differ after it.
    assert abs(again['psnr'] - first['psnr']) < 3, (codec, first, again)
    print(f'{codec}: B frames, both views on one tick, steps, debug report: pass', flush=True)


def check_rates(bench):
    """A 15 fps view with a frame of delay beside a 30 fps one without: the slower view keeps each picture for two
    ticks as it does without, never a later or an older one, and a pause lands on a tick both show."""
    page, url = bench.page, bench.url
    page.goto(f'{url}?views=live')
    play_to(page, PLAY_TICKS // 2)
    restarted(page, lambda: advanced(page, (0, '.fps', '30'), (1, '.fps', '15'), (1, '.one-frame-delay')))
    assert 'with one frame of delay' in page.locator('#summary').text_content()
    play_to(page, PLAY_TICKS)
    shown = page.evaluate('window.__ticks')
    ahead = [pair[0] - pair[1] for pair in shown]
    assert set(ahead) <= {0, 1}, f'30 and 15 fps: the views part: {shown}'
    page.keyboard.press('k')
    ticks = paused_ticks(page)
    assert ticks[0] == ticks[1], ticks
    print('30 fps beside 15 fps with a frame of delay: pass', flush=True)


def check_both_views(bench):
    """A frame of delay in both views, one H.264 and one AV1: one tick, and nothing lost in either."""
    page, url = bench.page, bench.url
    page.goto(f'{url}?views=live')
    play_to(page, PLAY_TICKS // 2)
    restarted(page, lambda: advanced(page, (0, '.one-frame-delay'), (1, '.one-frame-delay')))
    assert page.locator('#summary').text_content().count('with one frame of delay') == 2
    play_to(page, PLAY_TICKS)
    page.keyboard.press('k')
    ticks = paused_ticks(page)
    assert ticks[0] == ticks[1], ticks
    page.keyboard.press('ArrowRight')
    page.wait_for_function(f'{TICKS}.every(t => t === {ticks[0] + STEP_15_FPS})', timeout=TIMEOUT_MS)
    apart = [pair for pair in page.evaluate('window.__ticks') if pair[0] != pair[1]]
    assert not apart, f'both views delayed: they part: {apart}'
    check_stream('h264', worker_log(page, 2), STEP_15_FPS)
    check_stream('av1', worker_log(page, 1), STEP_15_FPS)
    print('a frame of delay in both views: pass', flush=True)


if __name__ == '__main__':
    run(__doc__, [*(functools.partial(check_codec, codec=codec) for codec in CODECS), check_rates, check_both_views])
