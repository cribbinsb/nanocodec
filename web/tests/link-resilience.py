#!/usr/bin/env python3
"""Long-term references and intra refresh over the RTP link, in headless Chromium, after tools/web/build.sh:
where a codec codes both together (H.264, HEVC, VVC) the comparison runs with both on; in AV1, which
does not, each disables the other with a reason, and it runs with either, also after a change of codec.

  python3 web/tests/link-resilience.py
"""
from delay_page import TIMEOUT_MS, advanced, play_to, run

TOGETHER = ('h264', 'hevc', 'vvc')
RUN_TICKS = 10


def state(page, control):
    """View B's `control`: whether it is on, whether it is disabled, and its tooltip."""
    return page.evaluate("""control => { const c = document.querySelectorAll(control)[1];
        return [c.checked, c.disabled, c.closest('label').title]; }""", control)


def runs(page, start, **on):
    """After `start`, the comparison restarts and runs with exactly the repairs `on` in its settings."""
    before = page.evaluate('window.__workers.length')
    start()
    page.wait_for_function(f"""window.__workers.length > {before} && window.__workers.at(-1).length >= {RUN_TICKS}
        || document.querySelector('#session-stats').textContent === 'Comparison stopped'""", timeout=TIMEOUT_MS)
    assert page.locator('#session-stats').text_content() != 'Comparison stopped', page.locator('#notice').text_content()
    assert (state(page, '.ltr')[0], state(page, '.refresh')[0]) == (on['ltr'], on['refresh']), on


def check_together(bench):
    page = bench.page
    for codec in TOGETHER:
        page.goto(f'{bench.url}?codec={codec}&preset=fast&size=640x360&fps=30&kbps=400')
        play_to(page, RUN_TICKS)
        runs(page, page.locator('[data-link="rtp"]').nth(1).click, ltr=True, refresh=False)
        runs(page, lambda: advanced(page, (1, '.refresh')), ltr=True, refresh=True)
        print(f'{codec}: long-term references with intra refresh: pass', flush=True)
    # The codec left had both on: AV1 keeps the long-term reference.
    runs(page, lambda: page.locator('.codec-picker').nth(1).select_option('av1'), ltr=True, refresh=False)
    print('vvc to av1 with both on: pass', flush=True)


def check_either(bench):
    page = bench.page
    page.goto(f'{bench.url}?codec=av1&preset=fast&size=640x360&fps=30&kbps=400')
    play_to(page, RUN_TICKS)
    runs(page, page.locator('[data-link="rtp"]').nth(1).click, ltr=True, refresh=False)
    on, off, why = state(page, '.refresh')
    assert off and not on and 'long-term reference off first' in why, why
    runs(page, lambda: advanced(page, (1, '.ltr')), ltr=False, refresh=False)
    assert not state(page, '.refresh')[1], 'intra refresh is offered without the long-term reference'
    runs(page, lambda: advanced(page, (1, '.refresh')), ltr=False, refresh=True)
    on, off, why = state(page, '.ltr')
    assert off and not on and 'intra refresh off first' in why, why
    runs(page, lambda: advanced(page, (1, '.refresh')), ltr=False, refresh=False)
    assert not state(page, '.ltr')[1], 'the long-term reference is offered again'
    runs(page, lambda: advanced(page, (1, '.ltr')), ltr=True, refresh=False)
    print('av1: either long-term references or intra refresh, each with its reason: pass', flush=True)


if __name__ == '__main__':
    run(__doc__, [check_together, check_either])
