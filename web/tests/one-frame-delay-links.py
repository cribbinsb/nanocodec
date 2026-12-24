#!/usr/bin/env python3
"""One frame of delay over the RTP link and a lossy network, with analysis and beside the settings it
excludes, in headless Chromium, after tools/web/build.sh. Checks:

- the RTP link shows every picture, so does a network that delays and loses none; over a lossy one the
  views stay on one tick, in every codec that goes over RTP;
- the first key frame, sent before any picture can be shown, is counted and in the download;
- each MS-SSIM is filed under the picture it was measured on;
- losses are repaired from long-term references, also with intra refresh;
- spatial layers go with the delay: the layer shown changes on request, a debug report replays, and over a
  lossy network a lost layer comes back;
- a temporal layer count, which the delay excludes, is disabled with a reason; the delay is off by default.

  NC_NANOCODEC_BIN=path/to/nanocodec python3 web/tests/one-frame-delay-links.py [--screenshots DIR]
"""
import subprocess
import sys
from pathlib import Path

from delay_page import (
    LOSS_PERCENT, PLAY_TICKS, TICKS, TIMEOUT_MS, WEB, advanced, check_stream, paused_ticks, play_to, run, set_loss, worker_log,
)

# Ticks a lossless and a lossy link run.
LINK_TICKS, LOSSY_TICKS = 60, 150
# The codecs that go over the lossy network beside H.264, and how many frames a loss may take to repair.
LOSSY_CODECS = ('hevc', 'vvc', 'av1', 'vp9')
# The codecs with spatial layers.
LAYERED_CODECS = ('av1', 'vp9')
# The controls changed for some: intra refresh on, which AV1 codes only without long-term references.
RESILIENCE = {'hevc': ['.refresh'], 'av1': ['.ltr', '.refresh']}
RECOVERY_FRAMES = 12
# Frames the default lossy network holds at 30 fps (50 to 70 ms).
IN_FLIGHT_FRAMES = 3
# H.264 NAL unit types (Table 7-1).
H264_SLICE, H264_IDR, H264_SPS = 1, 5, 7


def check_first_key(bench):
    """Over a network that takes longer than a frame, with and without a frame of delay: the first frames, sent before
    any picture can be shown, are counted and in the download, which starts with the key frame."""
    page, url = bench.page, bench.url
    for delay in (0, 1):
        page.goto(f'{url}?codec=h264&preset=fast&size=640x360&fps=30&kbps=400&delay={delay}')
        play_to(page, PLAY_TICKS // 2)
        starts = page.evaluate('window.__workers.length')
        set_loss(page, 1, 0)
        page.locator('[data-link="lossy"]').nth(1).click()
        page.wait_for_function(f'window.__workers.length > {starts}', timeout=TIMEOUT_MS)
        page.wait_for_function(f'(window.__screen.at(-1)?.length ?? 0) >= {PLAY_TICKS}', timeout=TIMEOUT_MS)
        page.keyboard.press('k')
        tick = paused_ticks(page)[1]
        counted = page.locator('.frame-count').nth(1).inner_text()
        assert counted.startswith(f'{tick + 1} frames'), f'delay {delay}: {counted} at tick {tick}'
        # All but those still on their way: the network's delay is two frames and a bit.
        decoded = page.evaluate('window.__screen').pop()[-1]['decoded']
        assert tick + 1 - IN_FLIGHT_FRAMES <= decoded <= tick + 1, f'delay {delay}: {decoded} counted as decoded of {tick + 1} sent'
        # The label gives the picture's own time, which the network has made older than the capture.
        drawn = [picture['picture'] for picture in page.evaluate('window.__screen').pop() if picture['picture'] is not None][-1]
        label = page.locator('.frame-badge').nth(1).inner_text()
        assert drawn < tick and f'{drawn / 30:.2f} s' in label, f'delay {delay}: {label!r} for picture {drawn} at tick {tick}'
        with page.expect_download() as saved:
            page.locator('.download').nth(1).click()
        stream = Path(saved.value.path()).read_bytes()
        kinds = [unit[0] & 31 for unit in stream.split(b'\0\0\1')[1:]]
        coded = [kind for kind in kinds if kind in (H264_SLICE, H264_IDR)]
        assert H264_SPS in kinds and coded[0] == H264_IDR, f'delay {delay}: the download starts with {kinds[:4]}'
        print(f'the first key over a slow network, delay {delay}: {counted}: pass', flush=True)


def check_link_scores(bench):
    """Analysis over a network that delays and loses nothing, with and without a frame of delay: the debug report has each
    MS-SSIM with the frame it was measured on, older than the capture it was shown at, and the replay measures the same."""
    page, url, scratch, tools = bench.page, bench.url, bench.scratch, bench.tools
    for delay in (0, 1):
        page.goto(f'{url}?codec=h264&preset=fast&size=640x360&fps=30&kbps=400&delay={delay}')
        play_to(page, PLAY_TICKS // 2)
        starts = page.evaluate('window.__workers.length')
        set_loss(page, 1, 0)
        page.locator('[data-link="lossy"]').nth(1).click()
        page.wait_for_function(f'window.__workers.length > {starts}', timeout=TIMEOUT_MS)
        starts = page.evaluate('window.__workers.length')
        page.locator('.analysis-toggle').click()
        page.wait_for_function(f'window.__workers.length > {starts} && window.__scores.at(-1).length >= 3', timeout=TIMEOUT_MS)
        page.keyboard.press('k')
        paused_ticks(page)
        # The paused picture is scored last.
        page.wait_for_function("window.__scores.at(-1).at(-1).picture === window.__screen.at(-1).findLast(p => p.picture !== null).picture", timeout=TIMEOUT_MS)
        scores = page.evaluate('window.__scores').pop()
        assert all(score['picture'] < score['tick'] for score in scores), scores
        report = tools.report_of_paused(page, scratch / f'scores-{delay}.md')
        logged = {frame['tick']: frame['msSsim'] for frame in tools.parse_state(report)['views'][1]['frames'] if frame.get('msSsim') is not None}
        assert logged == {score['picture']: score['value'] for score in scores}, (logged, scores)
        # The replay does not run a link, so of its checks only these count: each score, measured again on the frame it names.
        replayed = subprocess.run([sys.executable, str(WEB.parent / 'tools/web/replay-debug-report.py'), str(report)], capture_output=True, text=True)
        again = [line for line in replayed.stdout.splitlines() if ' MS-SSIM ' in line]
        named = {int(line.split(' tick ')[1].split()[0]) for line in again}
        assert named == set(logged) and all(line.startswith('ok') for line in again), again or replayed.stderr[-2000:]
        page.locator('.analysis-toggle').click()
        print(f'MS-SSIM over a slow network, delay {delay}: {len(scores)} scores on their own frames: pass', flush=True)


def check_lossy_codecs(bench):
    """The lossy network with each other codec that goes over RTP: every picture drawn is its own time's, the
    same time after it before and after the losses, pictures are drawn again after the last loss, and it was repaired
    from a long-term reference where the stream has them, else by a key frame on request."""
    page, url = bench.page, bench.url
    for codec in LOSSY_CODECS:
        page.goto(f'{url}?codec={codec}&preset=fast&size=640x360&fps=15&kbps=300&delay=1')
        play_to(page, PLAY_TICKS // 2)
        starts = page.evaluate('window.__workers.length')
        set_loss(page, 1, LOSS_PERCENT)
        advanced(page, *((1, control) for control in RESILIENCE.get(codec, [])))
        page.locator('[data-link="lossy"]').nth(1).click()
        page.wait_for_function(f'window.__workers.length > {starts}', timeout=TIMEOUT_MS)
        page.wait_for_function(f'(window.__screen.at(-1)?.length ?? 0) >= {LOSSY_TICKS}', timeout=TIMEOUT_MS)
        screen = page.evaluate('window.__screen')[-1]
        drawn = [picture for picture in screen if picture['picture'] is not None]
        reference = '.ltr' not in RESILIENCE.get(codec, [])
        assert screen[-1]['lost'] and screen[-1]['reports' if reference else 'keyRequests'], f'{codec}: {screen[-1]}'
        lags = {picture['tick'] - picture['picture'] for picture in drawn}
        assert len(lags) == 1, f'{codec}: pictures shown {sorted(lags)} ticks after their time'
        assert all(picture['psnr'] for picture in drawn), codec
        since = next(i for i, picture in enumerate(screen) if picture['lost'] == screen[-1]['lost'])
        after = [picture for picture in screen[since:] if picture['picture'] is not None]
        assert after or len(screen) - since < RECOVERY_FRAMES, f'{codec}: no picture since the last loss'
        assert len(drawn) > len(screen) * 2 // 3, f'{codec}: {len(drawn)} of {len(screen)} drawn'
        print(f"{codec}, lossy {LOSS_PERCENT} %: {len(drawn)} of {len(screen)} drawn, {screen[-1]['lost']} packets lost, {screen[-1]['reports']} losses reported, {screen[-1]['keyRequests']} keys requested, always {lags.pop()} ticks after their time", flush=True)


def disabled(page, view, selector):
    """Whether a control is disabled, and the reason its label gives."""
    return page.evaluate(f"(() => {{ const c = document.querySelectorAll('{selector}')[{view}]; return [c.disabled, c.closest('label').title]; }})()")


def check_spatial_layers(bench):
    """Two spatial layers with a frame of delay: every picture in time and in the layer chosen, a debug report that
    replays, and over a lossy network pictures of their own time, the upper layer shown again after losses."""
    page, url, scratch, tools = bench.page, bench.url, bench.scratch, bench.tools
    for codec in LAYERED_CODECS:
        page.goto(f'{url}?codec={codec}&preset=fast&size=640x360&fps=30&kbps=400&delay=1')
        play_to(page, PLAY_TICKS // 2)
        starts = page.evaluate('window.__workers.length')
        advanced(page, (1, '.spatial-layers', '2'))
        page.wait_for_function(f'window.__workers.length > {starts}', timeout=TIMEOUT_MS)
        page.wait_for_function("document.querySelector('#summary').textContent.includes('2 spatial layers and one frame of delay')", timeout=TIMEOUT_MS)
        page.wait_for_function(f'(window.__workers.at(-1)?.length ?? 0) >= {PLAY_TICKS}', timeout=TIMEOUT_MS)
        assert {frame['layer'] for frame in worker_log(page, 1)} == {1}, codec
        page.keyboard.press('k')
        paused_ticks(page)
        # Before the layer changes: the replay decodes every layer.
        tools.replay(tools.report_of_paused(page, scratch / f'layers-{codec}.md'))
        page.keyboard.press('k')
        for chosen, layer in (('1', 0), ('0', 1)):
            advanced(page, (1, '.operating-point', chosen))
            page.wait_for_function(f'window.__workers.at(-1).at(-1).layer === {layer}', timeout=TIMEOUT_MS)
        page.keyboard.press('k')
        paused_ticks(page)
        check_stream(codec, worker_log(page, 1))

        # Playing again before the link changes: a comparison restarted while paused stays so.
        tick = page.evaluate(TICKS)[1]
        page.keyboard.press('k')
        play_to(page, tick + 1)
        starts = page.evaluate('window.__workers.length')
        page.locator('[data-link="rtp"]').nth(1).click()
        page.wait_for_function(f'window.__workers.length > {starts}', timeout=TIMEOUT_MS)
        page.wait_for_function(f'(window.__screen.at(-1)?.length ?? 0) >= {LINK_TICKS}', timeout=TIMEOUT_MS)
        screen = page.evaluate('window.__screen')[-1][-LINK_TICKS // 2:]
        assert all(picture['picture'] is not None and picture['layer'] == 1 for picture in screen), f'{codec}, no loss: {screen}'
        starts = page.evaluate('window.__workers.length')
        set_loss(page, 1, LOSS_PERCENT)
        page.locator('[data-link="lossy"]').nth(1).click()
        page.wait_for_function(f'window.__workers.length > {starts}', timeout=TIMEOUT_MS)
        page.wait_for_function(f'(window.__screen.at(-1)?.length ?? 0) >= {LOSSY_TICKS}', timeout=TIMEOUT_MS)
        screen = page.evaluate('window.__screen')[-1]
        drawn = [picture for picture in screen if picture['picture'] is not None]
        assert screen[-1]['lost'] and screen[-1]['reports'], f'{codec}: {screen[-1]}'
        # A lower layer whose upper one is lost waits for it until the next picture to arrive is due: one tick more, and
        # one for each picture after it that is lost whole.
        lags = [picture['tick'] - picture['picture'] for picture in drawn]
        shown = {picture['picture'] for picture in drawn}
        for picture, lag in zip(drawn, lags):
            passed_over = range(picture['picture'] + 1, picture['picture'] + lag - min(lags))
            assert shown.isdisjoint(passed_over), f"{codec}: picture {picture['picture']} shown {lag} ticks after its time, {min(lags)} is usual"
        assert all(picture['layer'] == 0 for picture, lag in zip(drawn, lags) if lag > min(lags)), (codec, screen)
        assert all(picture['psnr'] for picture in drawn), codec
        assert len(drawn) > len(screen) * 2 // 3, f'{codec}: {len(drawn)} of {len(screen)} drawn'
        full = [picture for picture in drawn if picture['layer'] == 1]
        reported = next(i for i, picture in enumerate(screen) if picture['reports'])
        assert any(picture['tick'] > screen[reported]['tick'] + RECOVERY_FRAMES for picture in full), f'{codec}: the upper layer stays lost'
        print(f"{codec}, 2 spatial layers, lossy {LOSS_PERCENT} %: {len(drawn)} of {len(screen)} drawn, {len(full)} in full size, {screen[-1]['lost']} packets lost, {screen[-1]['reports']} losses reported", flush=True)


def check_links(bench):
    """H.264 with a frame of delay beside AV1 without, over RTP, a lossy network, and with analysis on."""
    page, url, shots = bench.page, bench.url, bench.shots
    page.goto(f'{url}?views=live')
    play_to(page, PLAY_TICKS // 2)
    for view in (0, 1):
        assert page.locator('.one-frame-delay').nth(view).input_value() == '0', 'the delay is off by default'
    assert not any(frame['order'] is not None and frame['bytes'] != frame['sent'] for frame in worker_log(page, 1))
    starts = page.evaluate('window.__workers.length')
    advanced(page, (0, '.one-frame-delay', '1'))
    page.wait_for_function(f'window.__workers.length > {starts}', timeout=TIMEOUT_MS)
    page.wait_for_function("document.querySelector('#summary').textContent.includes('with one frame of delay')", timeout=TIMEOUT_MS)
    for selector in ('.ltr', '.refresh'):
        off, why = disabled(page, 0, selector)
        assert not off, (selector, why)
    off, why = disabled(page, 0, '.layers')
    assert off and ('one frame of delay' in why or 'a frame of delay' in why), ('.layers', off, why)

    if shots:
        page.evaluate("document.querySelectorAll('details.advanced, details.link-details').forEach(d => { d.open = true; })")
    for mode, ticks, loss in (('rtp', LINK_TICKS, 0), ('lossy', LINK_TICKS, 0), ('lossy', LOSSY_TICKS, LOSS_PERCENT)):
        starts = page.evaluate('window.__workers.length')
        # The loss before the link starts: a change while it is starting may miss its first packets.
        set_loss(page, 0, loss)
        if loss:
            # Already on the lossy link: start it again.
            page.locator('[data-link="bitstream"]').first.click()
            page.wait_for_function(f'window.__workers.length > {starts}', timeout=TIMEOUT_MS)
            starts = page.evaluate('window.__workers.length')
        page.locator(f'[data-link="{mode}"]').first.click()
        page.wait_for_function(f'window.__workers.length > {starts}', timeout=TIMEOUT_MS)
        page.evaluate('window.__ticks = []')
        page.wait_for_function(f"(window.__workers.at(-2)?.length ?? 0) >= {ticks}", timeout=TIMEOUT_MS)
        frozen = page.evaluate("[...document.querySelectorAll('.link-stat')].find(c => c.textContent.startsWith('Frozen'))?.querySelector('b').textContent")
        log = worker_log(page, 2)
        assert mode == 'lossy' or frozen == '0', f'{mode}: {frozen} frozen'
        assert [f['tick'] for f in log] == sorted({f['tick'] for f in log}), mode
        shown = page.evaluate(TICKS)
        assert shown[0] == shown[1], (mode, shown)
        # The last ones: the first captures come before any picture is due.
        screen = page.evaluate('window.__screen')[-2][-LINK_TICKS // 2:]
        missing = sum(picture['picture'] is None or picture['psnr'] is None for picture in screen)
        # A pair arrives at one capture and is decoded ahead of its time: two pictures, drawn one by one.
        drawn = sum(picture['picture'] is not None for picture in page.evaluate('window.__screen')[-2])
        decoded = page.evaluate('window.__screen')[-2][-1]['decoded']
        assert drawn <= decoded <= drawn + 4, f'{mode}: {decoded} counted as decoded, {drawn} drawn'
        stats = page.evaluate("[...document.querySelectorAll('.link-stat')].map(c => c.textContent).join(' | ')")
        assert loss or not missing, f'{mode}: {missing} of {len(screen)} pictures not shown: {stats}, {page.evaluate("window.__screen")[-2]}'
        if shots:
            page.screenshot(path=shots / f'{mode}-{loss}.png', full_page=True)
        print(f'{mode} {loss} %: {len(log)} frames, {frozen} frozen, {missing} of the last {len(screen)} not shown', flush=True)
    page.locator('[data-link="bitstream"]').first.click()
    page.locator('.analysis-toggle').click()
    page.wait_for_function("[...document.querySelectorAll('.analysis-stats')].every(s => s.querySelector('table'))", timeout=TIMEOUT_MS)
    if shots:
        page.screenshot(path=shots / 'analysis.png', full_page=True)
    page.locator('.analysis-toggle').click()
    advanced(page, (0, '.one-frame-delay', '0'))
    page.wait_for_function("!document.querySelector('.layers').disabled", timeout=TIMEOUT_MS)
    print('links, analysis, excluded settings: pass', flush=True)


if __name__ == '__main__':
    run(__doc__, [check_first_key, check_link_scores, check_lossy_codecs, check_spatial_layers, check_links])
