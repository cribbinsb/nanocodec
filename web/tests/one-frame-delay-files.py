#!/usr/bin/env python3
"""A local file to its end, with and without one frame of delay, in headless Chromium, after
tools/web/build.sh: every frame is shown, scored and recorded, the last one too, played or stepped to,
also over a network that still holds the last pictures when the file ends.

  python3 web/tests/one-frame-delay-files.py
"""
from delay_page import (
    LOCAL_FILE_TICKS, LOSS_PERCENT, PLAY_TICKS, STEP_15_FPS, TIMEOUT_MS, advanced, ended_ticks, open_file,
    paused_ticks, play_to, restarted, run, set_loss, step_to, worker_log,
)


def check_whole_file(page):
    """The local file, both views at 15 fps, plays to its end: every frame is shown, scored and recorded, the last one too."""
    frames = LOCAL_FILE_TICKS // STEP_15_FPS
    ends = ended_ticks(page)
    assert ends == [LOCAL_FILE_TICKS - STEP_15_FPS] * 2, f'local file: the views end on {ends}'
    for view, log in enumerate((worker_log(page, 2), worker_log(page, 1))):
        assert [frame['tick'] for frame in log] == list(range(0, LOCAL_FILE_TICKS, STEP_15_FPS)), f'local file, view {view}: {len(log)} of {frames} frames'
        assert log[-1]['psnr'], f'local file, view {view}: the last picture is not scored'
        page.wait_for_function(f"document.querySelectorAll('.effective')[{view}].textContent.includes('{frames} recorded frames')", timeout=TIMEOUT_MS)


def check_local_file(bench):
    """A local file to its end, H.264 beside AV1: with no delay, then with a frame of delay for H.264."""
    page, url = bench.page, bench.url
    page.goto(f'{url}?views=live')
    play_to(page, PLAY_TICKS // 2)
    open_file(page)
    check_whole_file(page)
    print('local file, no delay: every frame to its end: pass', flush=True)

    page.goto(f'{url}?views=live')
    play_to(page, PLAY_TICKS // 2)
    advanced(page, (0, '.one-frame-delay', '1'))
    page.wait_for_function("document.querySelector('#summary').textContent.includes('with one frame of delay')", timeout=TIMEOUT_MS)
    open_file(page)
    play_to(page, PLAY_TICKS)
    delayed, plain = worker_log(page, 2), worker_log(page, 1)
    ticks = [frame['tick'] for frame in delayed]
    assert ticks == sorted(set(ticks)) and all(frame['psnr'] for frame in delayed), ticks
    apart = [pair for pair in page.evaluate('window.__ticks') if pair[0] != pair[1]]
    assert not apart, f'local file: the views part: {apart}'
    assert {frame['tick'] for frame in plain[:len(delayed) - 2]} <= set(ticks), 'the views code the same captures'
    check_whole_file(page)
    print('local file, a frame of delay: every frame to its end: pass', flush=True)

    # A 30 fps view beside it, whose last frame comes after the last one both show.
    restarted(page, lambda: advanced(page, (1, '.fps', '30')))
    play_to(page, LOCAL_FILE_TICKS - 4 * STEP_15_FPS)
    page.keyboard.press('k')
    tick = paused_ticks(page)[0]
    workers = page.evaluate('window.__workers.length')
    while tick < LOCAL_FILE_TICKS - STEP_15_FPS:
        tick += STEP_15_FPS
        step_to(page, tick)
    assert page.evaluate('window.__workers.length') == workers, 'stepping to the last frame restarted the comparison'
    page.keyboard.press('ArrowRight')
    ends = ended_ticks(page)
    assert ends == [LOCAL_FILE_TICKS - STEP_15_FPS, LOCAL_FILE_TICKS - 1], ends
    print('local file: stepped to its last frame, and past it to the end: pass', flush=True)


def on_local_file(page, url, delay, loss):
    """The local file beside its original, coded as H.264 at 15 fps and sent over the lossy network with `loss` %."""
    page.goto(f'{url}?codec=h264&preset=fast&size=640x360&fps=15&kbps=300&delay={delay}')
    play_to(page, PLAY_TICKS // 2)
    set_loss(page, 1, loss)
    page.locator('[data-link="lossy"]').nth(1).click()
    open_file(page)


def check_file_over_network(bench):
    """A local file over a network that holds its last pictures when the file ends: they still arrive and are drawn, also
    after a hold on the last capture."""
    page, url = bench.page, bench.url
    last, frames = LOCAL_FILE_TICKS - STEP_15_FPS, LOCAL_FILE_TICKS // STEP_15_FPS
    label = "document.querySelectorAll('.frame-badge')[1].textContent"

    def check_end(loss, delay):
        ends = ended_ticks(page)
        screen = page.evaluate('window.__screen').pop()
        drawn = [picture['picture'] for picture in screen if picture['picture'] is not None]
        assert drawn == sorted(set(drawn)), drawn
        assert ends[1] == last and len(worker_log(page, 1)) == frames, (ends, len(worker_log(page, 1)))
        if not loss:
            assert drawn[-1] == last and screen[-1]['decoded'] == frames, f'delay {delay}: ends on {drawn[-3:]}, {screen[-1]["decoded"]} decoded'
            assert f'{last / 30:.2f} s' in page.evaluate(label), page.evaluate(label)
            assert not delay or len(drawn) == frames, f'{len(drawn)} of {frames} drawn'
        return len(drawn)

    for delay, loss in ((0, 0), (1, 0), (1, LOSS_PERCENT)):
        on_local_file(page, url, delay, loss)
        print(f'local file over a slow network, delay {delay}, {loss} % lost: {check_end(loss, delay)} of {frames} drawn, to its end: pass', flush=True)
    on_local_file(page, url, 1, 0)
    play_to(page, LOCAL_FILE_TICKS - 4 * STEP_15_FPS)
    page.keyboard.press('k')
    tick = paused_ticks(page)[1]
    while tick < last:
        tick += STEP_15_FPS
        step_to(page, tick)
    # Held on the last capture, the network's time stands still too.
    assert f'{last / 30:.2f} s' not in page.evaluate(label), page.evaluate(label)
    page.keyboard.press('k')
    check_end(0, 1)
    print('local file over a slow network: held on its last frame, then to its end: pass', flush=True)


if __name__ == '__main__':
    run(__doc__, [check_local_file, check_file_over_network])
