#!/usr/bin/env python3
"""Bounded real-browser demo smoke with synthetic webcam, isolated HTTP/profile.

    browser-product-smoke.py [--engine chromium|firefox|webkit] [--no-simd]

Chromium by default (the page tests' engine); tools/web/browser_engines.py runs
it in Firefox and WebKit too. --no-simd (Chromium only) switches WebAssembly
SIMD off, so the page runs the scalar module (web/wasm.js).
"""
import argparse
import functools
import http.server
import io
import json
import os
from pathlib import Path
import re
import struct
import sys
import threading
from playwright.sync_api import TimeoutError as PlaywrightTimeoutError, sync_playwright

web = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(web.parent / 'tools/web'))
from browser_engines import launch_options, playwright_environment  # noqa: E402

parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
parser.add_argument('--engine', choices=['chromium', 'firefox', 'webkit'], default='chromium')
parser.add_argument('--no-simd', action='store_true')
args = parser.parse_args()
playwright_environment()
class Quiet(http.server.SimpleHTTPRequestHandler):
    """Static files with HTTP range requests, as real hosts serve them: a browser
    seeks a video (the page's Step) only when the server answers ranges."""
    def log_message(self, *_):
        pass

    def send_head(self):
        requested = re.fullmatch(r'bytes=(\d+)-(\d*)', self.headers.get('Range', ''))
        path = self.translate_path(self.path)
        if not requested or not os.path.isfile(path):
            return super().send_head()
        with open(path, 'rb') as f:
            data = f.read()
        start = int(requested[1])
        end = min(int(requested[2] or len(data) - 1), len(data) - 1)
        self.send_response(206)
        self.send_header('Content-Type', self.guess_type(path))
        self.send_header('Content-Range', f'bytes {start}-{end}/{len(data)}')
        self.send_header('Content-Length', str(end - start + 1))
        self.send_header('Accept-Ranges', 'bytes')
        self.end_headers()
        return io.BytesIO(data[start:end + 1])

    def copyfile(self, source, outputfile):
        # The browser drops range requests it no longer needs (a seek, a loop).
        try:
            super().copyfile(source, outputfile)
        except (BrokenPipeError, ConnectionResetError):
            pass

# RTP over the lossy network (link-panel.js, rtp-link.js), view A live, B the original:
# per codec, loss with long-term reference feedback and key requests must be followed by
# recovery (a decoded picture after every freeze); loss in enhancement layers only must
# not freeze the picture (temporal layers: the receiver drops what is lost; spatial
# layers: the base layer is shown). The loss is seeded, so every run loses the same packets.
# Loss-aware CBR (rate.loss_aware) is off by default and the rate line says so; checked,
# the encoder gets it with the network's loss as its hint, and a live loss change reaches
# the running encoder (encode-worker.js 'loss-rate').
RTP_CODECS = ('h264', 'hevc', 'vvc', 'av1', 'vp9')
# [codec, temporal layers, spatial layers]: layered loss, enhancement layers only.
RTP_LAYERED = (('h264', 2, 1), ('av1', 3, 1), ('vp9', 2, 1), ('av1', 1, 2), ('vp9', 1, 2))
# Loss (%) on every packet, and on enhancement packets only: there only the
# few small enhancement packets draw losses.
LOSS_PERCENT = {'all': '5', 'enhancement': '20'}
# The waits are bounded in frames, not time: a loaded page runs slowly, not
# wrongly. Each must be met within this many frames past the receiver...
WAIT_FRAMES = 400
# ...and the wall clock only catches a hung page.
HUNG_PAGE_MS = 600000


def rtp_scenarios(p):
    browser = p.chromium.launch(headless=True)
    page = browser.new_page()
    page_errors = []
    page.on('pageerror', lambda error: page_errors.append(str(error)))
    # Each decode worker's newest link state, by the worker's serial, and every encoder
    # config with the serial of the decode worker started with it (pipeline.js LiveView).
    page.add_init_script('''window.links = {}; window.configs = []; window.lossRates = []; let serial = 0, decoder = 0;
      const Original = Worker; window.Worker = class extends Original {
        constructor(url, ...args) { super(url, ...args);
          if (String(url).endsWith('decode-worker.js')) this.serial = decoder = ++serial;
          this.addEventListener('message', e => { if (e.data.link) window.links[this.serial] = e.data.link; }); }
        postMessage(d, ...rest) { if (d && d.config) window.configs.push({ config: d.config, decoder });
          if (d && d.type === 'loss-rate') window.lossRates.push(d.lossRate); super.postMessage(d, ...rest); } };''')
    page.goto(f'http://127.0.0.1:{server.server_port}/?views=live')
    page.locator('[data-source="scene"]').click()
    page.locator('.view-source [data-view-source="original"]').nth(1).click()
    page.locator('.resolution').nth(0).select_option('384x216')
    page.locator('.fps').nth(0).select_option('15')
    # AV2 has no RTP payload format: the RTP links are offered disabled, with the reason.
    page.locator('.codec-picker').nth(0).select_option('av2')
    page.wait_for_function("document.querySelector('[data-link=\"rtp\"]').disabled", timeout=30000)
    assert 'no RTP payload format' in page.locator('[data-link="rtp"]').first.get_attribute('title')
    results = {}

    def run(codec, temporal=1, spatial=1, scope='all', loss_aware=False):
        page.locator('.codec-picker').nth(0).select_option(codec)
        if page.locator('.spatial-layers').nth(0).is_enabled():
            page.locator('.spatial-layers').nth(0).select_option(str(spatial))
        page.locator('[data-link="lossy"]').first.click()
        page.locator('.layers').nth(0).select_option(str(temporal))
        details = page.locator('.network-advanced').first
        if not details.evaluate('d => d.open'):
            details.locator('summary').click()
        for selector, value in (('.loss-model', 'burst'), ('.loss-scope', scope)):
            page.locator(selector).first.select_option(value)
        for selector, value in (('.loss-percent', LOSS_PERCENT[scope]), ('.burst-length', '2'), ('.delay', '20'), ('.jitter', '5'), ('.seed', '3')):
            page.locator(selector).first.fill(value)
            page.locator(selector).first.dispatch_event('change')
        page.locator('.loss-aware').first.set_checked(loss_aware)
        # The run with these settings: its decode worker's link state.
        wanted = (f"c.config.codec === '{codec}' && c.config.spatialLayers === {spatial} && c.config.temporalLayers === {temporal}"
                  f" && c.config.link.mode === 'lossy' && c.config.link.resilience.lossAwareRc === {str(loss_aware).lower()}")
        page.wait_for_function(f"window.configs.some(c => {wanted})", timeout=60000)
        LINK_STATE = f"window.links[window.configs.findLast(c => {wanted}).decoder]"
        frames_past = f"({LINK_STATE}.framesDecoded + {LINK_STATE}.framesDropped)"

        def wait_frames(condition, what, start=0):
            # `condition` within WAIT_FRAMES frames past the receiver after `start`.
            page.wait_for_function(f"{LINK_STATE} && (({condition}) || {frames_past} >= {start + WAIT_FRAMES})",
                                   timeout=HUNG_PAGE_MS, polling=200)
            assert page.evaluate(condition), (codec, temporal, spatial, scope, what, page.evaluate(LINK_STATE))
            return page.evaluate(frames_past)

        # Frames are lost (the receiver dropped at least one), then the stream recovers:
        # 15 more pictures decoded after that, and the picture is not frozen. With
        # enhancement loss only, a lost packet is the loss: a one-packet top-layer frame
        # lost whole never reaches the receiver to be counted dropped (VP9 L1T2 lost 28
        # packets in 385 frames for one drop, 2026-11-28; at 5 % H.264 L1T2 took 393
        # frames and VP9 781 to the first drop, past a wall-clock wait on a loaded box).
        lost = f"{LINK_STATE}.packetsLost > 0" + ("" if scope == 'enhancement' else f" && {LINK_STATE}.framesDropped > 0")
        page.wait_for_function(f"{LINK_STATE}", timeout=HUNG_PAGE_MS, polling=200)
        start = page.evaluate(frames_past)
        dropped = wait_frames(lost, 'no frame lost', start)
        dropped_at = page.evaluate(f"{LINK_STATE}.framesDecoded")
        wait_frames(f"{LINK_STATE}.framesDecoded >= {dropped_at + 15} && !{LINK_STATE}.frozen", 'no recovery', dropped)
        state = page.evaluate(LINK_STATE)
        badge = page.locator('.frame-badge').first.inner_text()
        assert badge.startswith('RTP · RECEIVED'), badge
        overrides = page.evaluate(f"window.configs.findLast(c => {wanted}).config.overrides").split('\n')
        assert ('rate.loss_aware=1' in overrides) == loss_aware, overrides
        assert ('rate.loss_rate=0.050' in overrides) == loss_aware, overrides
        status = page.locator('.rate-status').first.inner_text()
        assert f"loss-aware CBR {'on' if loss_aware else 'off'}" in status, status
        assert not page_errors, page_errors
        return {key: state[key] for key in ('packetsSent', 'packetsLost', 'framesDecoded', 'framesFrozen', 'framesDropped', 'keyRequests', 'lossReports', 'recoveries')}

    # Off until the visitor checks it.
    assert not page.locator('.loss-aware').first.is_checked()
    for codec in RTP_CODECS:
        results[codec] = run(codec)
        assert results[codec]['framesDecoded'] > results[codec]['framesFrozen'], results[codec]
    for codec, temporal, spatial in RTP_LAYERED:
        name = f'{codec}-L{spatial}T{temporal}-enhancement-loss'
        results[name] = state = run(codec, temporal, spatial, 'enhancement')
        # Loss in enhancement layers never freezes the picture.
        assert state['framesFrozen'] == 0, (name, state)
        if spatial > 1:
            page.wait_for_function("document.querySelector('.frame-badge').textContent.includes('BASE LAYER')", timeout=60000, polling=100)
    results['h264-loss-aware'] = run('h264', loss_aware=True)
    page.locator('.loss-percent').first.fill('8')
    page.locator('.loss-percent').first.dispatch_event('change')
    page.wait_for_function("window.lossRates.includes(0.08)", timeout=30000, polling=100)
    assert not page_errors, page_errors
    page.locator('.loss-aware').first.set_checked(False)
    page.locator('[data-link="bitstream"]').first.click()
    browser.close()
    return results


server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), functools.partial(Quiet, directory=str(web)))
threading.Thread(target=server.serve_forever, daemon=True).start()
errors, notices = [], []
try:
    with sync_playwright() as p:
        engine = getattr(p, args.engine)
        browser = engine.launch(**launch_options(engine, args.engine, camera=True, simd=not args.no_simd))
        context = browser.new_context(accept_downloads=True)
        page = context.new_page()
        errors = []
        page.on('pageerror', lambda error: errors.append(str(error)))
        # Every failure notice and session line the page shows, printed if the test fails.
        page.on('console', lambda m: notices.append(m.text) if m.text.startswith('page: ') else None)
        page.add_init_script('''addEventListener('DOMContentLoaded', () => {
          for (const id of ['notice', 'session-stats']) new MutationObserver(() =>
            console.log(`page: ${id}: ${document.getElementById(id).textContent}`)).observe(document.getElementById(id), { childList: true, characterData: true, subtree: true });
        });''')
        # A live view has an encode and a decode worker (pipeline.js), created in that
        # order; a pre-encoded view has a decode worker only, an Original view an
        # original worker in its place; one capture worker feeds
        # every view. The hook records the decoded frames, the encoder configs, which
        # worker posts what to the page, the frames in flight per view (sent to the capture
        # worker for a view that codes the tick, not yet back from the view's decoder; a
        # stopped view's workers are terminated with frames still in them) and the most
        # frames one view has had in flight. Each
        # decoded frame records its view (a counter over every view ever created), since
        # the two views' decoders finish frames in no fixed order.
        page.add_init_script('''window.workerFrames=[];window.workerConfigs=[];window.workerScripts=[];
          window.pagePosts=new Set();window.maxInFlight=0;const views=[];
          window.framesInFlight=()=>views.filter(v=>!v.terminated).reduce((n,v)=>n+v.sent-v.received,0);
          const Original=Worker;window.Worker=class extends Original {
            constructor(url,...args){super(url,...args);const script=String(url).split('/').pop();
              window.workerScripts.push(script);
              if(script==='encode-worker.js')views.push(this.view={sent:0,received:0,decoder:false});
              else if(script==='decode-worker.js'||script==='original-worker.js'){if(!views.length||views.at(-1).decoder)views.push({sent:0,received:0});this.view=views.at(-1);this.view.decoder=true;}
              this.addEventListener('message', e=>{
              const d=e.data;window.pagePosts.add(script+':'+d.type);if(d.held)window.heldFrames=(window.heldFrames||0)+1;
              if(d.type==='frame')this.view.received++;
              if(d.pixels)window.workerFrames.push({view:views.indexOf(this.view),key:d.key,format:d.format,width:d.width,height:d.height,packet:d.packet?.length,earlier:(d.earlier||[]).length,psnr:d.psnr});
              window.repeatFrames=(window.repeatFrames||0)+Number(!!d.repeat)+(d.earlier||[]).filter(e=>e.repeat).length;
            });}
            postMessage(d,...rest){if(d.config)window.workerConfigs.push(d.config);
              if(d.type==='frame')views.filter(v=>!v.terminated).forEach((v,i)=>{if(d.coding[i]){v.sent++;window.maxInFlight=Math.max(window.maxInFlight,v.sent-v.received);}});
              super.postMessage(d,...rest);}
            terminate(){if(this.view)this.view.terminated=true;super.terminate();}
          };''')
        # Headless Chromium has only software GL (SwiftShader), which the automatic
        # choice refuses: ask for WebGL2 explicitly to exercise the GL display.
        # Every URL the page requests. The Resource Timing buffer keeps only the first 250
        # entries and the page has passed that before the pre-encoded step (each restart's
        # workers record their scripts and modules), so read them from an observer instead.
        page.add_init_script('''window.resourceNames = [];
          new PerformanceObserver(list => { for (const e of list.getEntries()) window.resourceNames.push(e.name); })
            .observe({ type: 'resource', buffered: true });''')
        # An engine without WebGL2 when headless and displayless (Firefox 150) runs the
        # page's CPU display path; the GL checks below need WebGL2.
        probe = context.new_page()
        webgl = probe.evaluate("!!document.createElement('canvas').getContext('webgl2')")
        probe.close()
        page.goto(f'http://127.0.0.1:{server.server_port}/' + ('?display=webgl2' if webgl else ''))
        # The page opens already comparing, without a user gesture: a pre-encoded x264
        # stream in A and live nanocodec H.264 Medium matched to it in B (app.js
        # OPENING_STREAM), on that stream's clip. Each view has decoded two frames (the
        # faster view can deliver several before the slower one's first, as frames are in flight).
        page.wait_for_function('[0, 1].every(v => window.workerFrames.filter(f => f.view === v).length >= 2)', timeout=60000)
        assert page.locator('#clip-credit').is_visible()
        # The scalar module's slowness is explained exactly when it is the one loaded (wasm.js).
        assert page.locator('#build-note').is_visible() == args.no_simd
        assert page.locator('#clip').input_value() == 'xiph-four-people'
        assert page.locator('.stream-picker').nth(0).input_value() == 'xiph-four-people-x264-medium-854x480-30fps-400k'
        summary = page.locator('#summary').inner_text()
        assert summary.startswith('Comparing x264 medium, pre-encoded H.264') and 'nanocodec H.264 Medium, encoding live (854×480, 30 fps, 400 kbps)' in summary, summary
        # The top bar has the source, the clip and one Pause button; nothing to start or stop.
        assert page.locator('#start').count() == 0 and page.locator('#original').count() == 0
        # Step buttons and Keys sit beside Pause; key frames are in the More menu.
        assert page.locator('#step').is_visible() and page.locator('#step-back').is_visible() and page.locator('#keys').is_visible()
        assert page.locator('#keyframe').is_hidden()
        # A sample clip is decoded frame by frame for the comparison (exact-source.js), not played.
        assert page.evaluate("document.querySelector('#input-video').paused")
        # Neither view holds a frame back: live H.264 under CBR codes frame 0 as it
        # arrives. Since c5efbff37 (owner ruling 2026-12-07) rate control reads no
        # start-up look-ahead, and only a fixed-QP stream with rate.fixed_qp_moving_key
        # asks for frame 1 first (Encoder::wants_look_ahead).
        assert page.evaluate('window.heldFrames || 0') == 0
        assert page.evaluate('window.workerFrames.filter(f => f.earlier).length') == 0
        # A decode worker for the stream, an encode and a decode worker for the live
        # view, one capture worker; frames pass from capture to encoder to decoder
        # over MessageChannels, so the encode worker posts nothing but 'ready' and,
        # once, the start-up warm-up's report (encode-warmup.js) to the page.
        assert sorted(page.evaluate('window.workerScripts')) == ['capture-worker.js', 'decode-worker.js', 'decode-worker.js', 'encode-worker.js']
        assert set(page.evaluate("[...window.pagePosts].filter(p => p.startsWith('encode-worker.js:'))")) <= {'encode-worker.js:ready', 'encode-worker.js:warmed'}
        # PSNR comes from the decode worker for every frame.
        assert page.evaluate('window.workerFrames.every(f => f.psnr > 20)')
        # The session line is short: frames compared and fps, and "running at" only
        # below real time (web/tests/exact-source.py checks nothing is skipped then);
        # its tooltip names the busiest worker.
        page.wait_for_function(r"/^\d+ frames compared · [0-9.]+ fps( · running at [0-9.]+× real time, so no frame is skipped)?$/.test(document.querySelector('#session-stats').textContent)"
                               r" && /^(Keeping up · slowest|Limited by) (encode|decode) [AB] \(\d+ ms\)$/.test(document.querySelector('#session-stats').title.split('\n').at(-1))", timeout=10000)
        autostart_configs = page.evaluate('window.workerConfigs')
        # matched to the opening stream: the benchmark key interval, 150 frames (5 s at 30 fps)
        assert [(c['codec'], c['width'], c['fps'], c['targetKbps'], c['peakKbps'], c['keyInterval'], c['preset']) for c in autostart_configs] == [('h264', 854, 30, 400, 800, 150, 'medium')], autostart_configs
        # Headless Chromium on SwiftShader loses new GL contexts once and restores them ~1 s later.
        if webgl:
            page.wait_for_function("[...document.querySelectorAll('.viewport canvas')].every(c => !c.getContext('webgl2').isContextLost())", timeout=10000)
        # Zoom (view-zoom.js): scrolling up on B zooms both views together, unsmoothed,
        # with a reset chip on each; Escape returns both to the whole picture.
        page.locator('.viewport').nth(1).hover(position={'x': 100, 'y': 60})
        for _ in range(6):
            page.mouse.wheel(0, -100)
        page.wait_for_function("[...document.querySelectorAll('.zoom-chip')].every(c => !c.hidden && /^[0-9.]+× · Reset$/.test(c.textContent))", timeout=5000)
        transforms = page.evaluate("[...document.querySelectorAll('.viewport canvas')].map(c => c.style.transform)")
        assert transforms[0] and transforms[0] == transforms[1], transforms
        page.locator('.viewport').nth(1).focus()
        page.keyboard.press('Escape')
        page.wait_for_function("[...document.querySelectorAll('.zoom-chip')].every(c => c.hidden) && [...document.querySelectorAll('.viewport canvas')].every(c => !c.style.transform)", timeout=5000)
        # Both views draw I420 with WebGL2 (renderer.js).
        display, frame_format = ('webgl2', 'i420') if webgl else ('cpu', 'rgba')
        assert page.evaluate("[...document.querySelectorAll('.viewport')].map(v => v.dataset.display)") == [display, display]
        assert page.evaluate(f"window.workerFrames.every(f => f.format === '{frame_format}')")
        # Clips come in 360p and 720p files (clips.js): the default 854x480 reads the 720p
        # one (scaled down), picking a clip restarts on it, and 640x360 switches to the 360p file.
        clip_files = "window.resourceNames.filter(n => n.includes('/clips/') && n.endsWith('.mp4'))"
        assert page.evaluate(clip_files)[-1].endswith('/clips/xiph-four-people-720p.mp4')
        assert page.evaluate('window.workerFrames.every(f => f.width === 854 && f.height === 480)')
        # The masthead links to the project page.
        assert page.locator('.project-link').get_attribute('href') == 'https://github.com/cribbinsb/nanocodec'
        # Only the opening clip loads on page open: no other clip file was requested.
        fetched = page.evaluate("window.resourceNames.filter(n => n.includes('/clips/') && n.endsWith('.mp4'))")
        assert all(n.endswith('/clips/xiph-four-people-720p.mp4') for n in fetched), fetched
        # Two live views from here: A live H.264 at the panel defaults (854x480, 15 fps,
        # 300 kbps), B AV1 at 15 fps and 300 kbps.
        page.locator('.view-source [data-view-source="live"]').nth(0).click()
        page.locator('.codec-picker').nth(1).select_option('av1')
        page.locator('.fps').nth(1).select_option('15')
        page.locator('.target-rate').nth(1).fill('300')
        page.locator('.target-rate').nth(1).dispatch_event('change')
        page.wait_for_function("window.workerConfigs.some(c => c.codec === 'av1' && c.fps === 15 && c.targetKbps === 300 && c.peakKbps === 600)", timeout=60000)
        missing = page.evaluate("""import('./clips.js').then(({ CLIPS, clipUrl }) => Promise.all(CLIPS.flatMap(c =>
          [360, 720].map(h => fetch(clipUrl(c, h), { method: 'HEAD' }).then(r => r.ok ? null : clipUrl(c, h)))))
          ).then(urls => urls.filter(Boolean))""")
        assert not missing, missing
        # The picker groups its clips (clips.js CLIP_GROUPS).
        assert page.evaluate("[...document.querySelectorAll('#clip optgroup')].map(g => g.label)") == ['People', 'Motion', 'Hard texture', 'Animation']
        for clip_id, resolution, variant in (('svt-waterfall', '640x360', '360p'), ('netflix-tango', '640x360', '360p'), ('svt-smoke-sauna', '1280x720', '720p')):
            for picker in page.locator('.resolution').all():
                picker.select_option(resolution)
            page.locator('#clip').select_option(clip_id)
            page.wait_for_function(f"{clip_files}.some(n => n.endsWith('/clips/{clip_id}-{variant}.mp4'))", timeout=10000)
            width = int(resolution.split('x')[0])
            before = page.evaluate('window.workerFrames.length')
            page.wait_for_function(f'window.workerFrames.slice({before}).filter(f => f.width === {width}).length >= 4', timeout=60000)
            # Views at the same frame rate show the same source instant: captures are
            # released together, in order (the badges carry the tick and its time).
            for _ in range(3):
                ticks = page.evaluate("[...document.querySelectorAll('.frame-badge')].map(b => b.dataset.tick)")
                assert ticks[0] == ticks[1], ticks
                page.wait_for_timeout(100)
        # Advanced (collapsed by default) offers what each codec supports: A is H.264, B AV1.
        assert page.evaluate("[...document.querySelectorAll('details.advanced')].every(d => !d.open)")
        for i in range(2):
            page.locator('details.advanced > summary').nth(i).click()
        page.wait_for_function("[...document.querySelectorAll('.advanced-toggles')].every(t => !t.hidden)", timeout=30000)
        offered = page.evaluate("""[...document.querySelectorAll('.advanced')].map(a =>
          [...a.querySelectorAll('[data-option]')].filter(l => !l.hidden).map(l => l.dataset.option))""")
        assert offered == [['blockQp', 'secondReference'], ['filmGrain', 'blockQp', 'secondReference']], offered
        # The frame delay is among each view's main settings, off.
        assert page.evaluate("[...document.querySelectorAll('.picture-options .one-frame-delay')].map(s => s.value)") == ['0', '0']
        # The temporal-layer control lives with the link's resilience options (fd7f51e0b).
        assert page.evaluate("[...document.querySelectorAll('.resilience')].map(r => r.querySelectorAll('[data-option=\"temporalLayers\"]').length)") == [1, 1]
        # Film grain and one parameter override on B: a bad line shows an inline error and
        # is not applied; a good one restarts B with it over the preset.
        page.evaluate('window.workerConfigs.length = 0')
        before = page.evaluate('window.workerFrames.length')
        page.locator('.film-grain').nth(1).check()
        page.wait_for_function("window.workerConfigs.some(c => c.codec === 'av1' && c.filmGrain)", timeout=10000)
        overrides = page.locator('.param-text').nth(1)
        overrides.fill('nope.nothing=1')
        overrides.dispatch_event('change')
        page.wait_for_function("document.querySelectorAll('.param-errors')[1].textContent.includes('Line 1: unknown parameter')")
        overrides.fill('av1.pre_tx_skip_score = 60')
        overrides.dispatch_event('change')
        page.wait_for_function("window.workerConfigs.some(c => c.codec === 'av1' && c.filmGrain && c.overrides === 'av1.pre_tx_skip_score=60')", timeout=10000)
        assert page.evaluate("document.querySelectorAll('.param-errors')[1].textContent") == ''
        page.wait_for_function(f'window.workerFrames.length >= {before} + 8', timeout=60000)
        assert not any(c['filmGrain'] or c['overrides'] for c in page.evaluate('window.workerConfigs') if c['codec'] != 'av1')
        search = page.locator('.param-search').nth(1)
        search.fill('rate.aq_strength')
        search.dispatch_event('input')
        assert 'range 0 to 3' in page.locator('.param-doc').nth(1).inner_text()
        # The equivalent CLI command, always shown under the view; the effective settings under Advanced.
        assert 'av1.pre_tx_skip_score=60' in page.locator('.advanced .effective').nth(1).inner_text()
        page.wait_for_function("document.querySelectorAll('.reproduce .cli')[1].textContent.startsWith('nanocodec encode')")
        command = page.locator('.reproduce .cli').nth(1).inner_text()
        for part in ('nanocodec encode --codec av1', '--bitrate 300', '--param av1.pre_tx_skip_score=60', '--film-grain', '--output stream.ivf'):
            assert part in command, command
        assert not errors, errors
        # A pre-encoded reference stream in B (reference.js) against live A at another
        # frame rate. Choosing the stream switches to its clip and fetches only its file;
        # "Match" sets A live to the stream's size, frame rate and bitrate; A then runs
        # at 30 fps against B's 15 fps stream.
        reference_id = 'xiph-johnny-openh264-640x360-15fps-150k'
        page.locator('.view-source [data-view-source="reference"]').nth(1).click()
        page.wait_for_function(f"[...document.querySelectorAll('.stream-picker')[1].options].some(o => o.value === '{reference_id}')", timeout=10000)
        # The switch keeps the playing clip: it picks that clip's first stream (panel.js
        # sourceChanged), filled in with the list, and restarts on it after the restart delay.
        switched_to = page.evaluate("document.querySelectorAll('.stream-picker')[1].value")
        assert switched_to == page.evaluate("import('./reference.js').then(m => m.loadManifest()).then(s => s.find(e => e.clip === 'svt-smoke-sauna').id)"), switched_to
        page.locator('.stream-picker').nth(1).select_option(reference_id)
        page.wait_for_function("document.querySelector('#clip').value === 'xiph-johnny'", timeout=10000)
        page.evaluate('window.workerConfigs.length = 0')
        page.locator('.match').nth(1).click()
        # Each of these settings restarts the comparison (stream file, workers), which
        # can take well over 10 s on a loaded machine: the same bound as the other restarts.
        matched = "window.workerConfigs.some(c => c.codec === 'h264' && c.width === 640 && c.fps === 15 && c.targetKbps === 150 && c.keyInterval === 150)"
        page.wait_for_function(matched, timeout=60000)
        page.locator('.fps').nth(0).select_option('30')
        page.wait_for_function("window.workerConfigs.some(c => c.width === 640 && c.fps === 30)", timeout=60000)
        badge_ticks = "[...document.querySelectorAll('.frame-badge')].map(b => +b.dataset.tick)"
        page.wait_for_function(f"document.querySelectorAll('.frame-badge')[1].textContent.startsWith('PRE-ENCODED') && {badge_ticks}.every(t => t > 30)", timeout=60000)
        assert page.locator('#view-note').is_visible() and 'frame rate' in page.locator('#view-note').inner_text()
        assert 'openh264-harness' in page.locator('.reproduce .cli').nth(1).inner_text()
        assert page.locator('.reproduce-label').nth(1).inner_text() == 'Encoder command'
        assert 'openh264 v' in page.locator('.reference-version').nth(1).text_content()
        assert page.locator('[data-metric="encode"]').nth(1).inner_text() == 'n/a'
        assert float(page.locator('[data-metric="psnr"]').nth(1).inner_text()) > 25
        # Streams are fetched by content hash (reference.js: `<file>?sha256=...`).
        fetched = page.evaluate("window.resourceNames.map(n => n.split('?')[0]).filter(n => n.includes('/streams-ref/') && n.endsWith('.ivf'))")
        # Files are fetched only for streams a comparison started with: the opening one, the
        # one picked when the source switched (fetched only if its restart ran before the
        # choice; that depends on timing) and the chosen one.
        names = {n.split('/')[-1] for n in fetched}
        opening = 'xiph-four-people-x264-medium-854x480-30fps-400k.ivf'
        assert f'{reference_id}.ivf' in names and names <= {opening, f'{switched_to}.ivf', f'{reference_id}.ivf'}, fetched
        # Pause lands both views on the next instant both code (a 15 fps instant: an even
        # tick); Step moves both to the next one.
        page.locator('#pause').click()
        page.wait_for_function("document.querySelector('#pause').textContent === 'Resume' && window.framesInFlight() === 0", timeout=30000)
        page.wait_for_timeout(300)
        paused_ticks = page.evaluate(badge_ticks)
        assert paused_ticks[0] == paused_ticks[1] and paused_ticks[0] % 2 == 0, paused_ticks
        # Step › beside Pause moves both views on; ‹ moves them back (an exact source).
        page.locator('#step').click()
        page.wait_for_function(f"{badge_ticks}.every(t => t === {paused_ticks[0] + 2})", timeout=30000)
        page.locator('#step-back').click()
        page.wait_for_function(f"{badge_ticks}.every(t => t === {paused_ticks[0]})", timeout=60000)
        page.locator('#pause').click()
        page.locator('.view-source [data-view-source="live"]').nth(1).click()
        # B restarts live (its frames resume) before the webcam run is configured.
        page.wait_for_function("document.querySelectorAll('.frame-badge')[1].textContent.startsWith('WASM DECODED')", timeout=60000)
        # A back at the default rates for the webcam run.
        for selector, kbps in (('.peak-rate', '600'), ('.target-rate', '300')):
            page.locator(selector).nth(0).fill(kbps)
            page.locator(selector).nth(0).dispatch_event('change')
        assert not errors, errors
        # Each of these changes restarts the clip comparison (a burst: one restart after the last).
        page.locator('.codec-picker').nth(0).select_option('vp9')
        page.locator('.codec-picker').nth(1).select_option('av2')
        for picker in page.locator('.resolution').all():
            picker.select_option('384x216')
        for picker in page.locator('.fps').all():
            picker.select_option('10')
        for picker in page.locator('.gop').all():
            picker.select_option('30')
        # Let that restart configure its encoders first: on a loaded machine they could
        # otherwise post their configs after the reset below and count as the webcam's.
        # The wait names the last change too (the key interval: 30 s at 10 fps), since on a
        # loaded machine the changes can be more than app.js RESTART_DELAY_MS apart and
        # restart the comparison more than once; an earlier restart's configs would
        # otherwise end the wait before the last one's.
        burst = ("['vp9', 'av2'].every(codec => window.workerConfigs.some(c => c.codec === codec && c.width === 384"
                 " && c.fps === 10 && c.keyInterval === 300))")
        page.wait_for_function(burst, timeout=60000)
        # Choosing the webcam starts it (camera access is asked for at once). Playwright's
        # WebKit on Linux refuses getUserMedia whatever its mock-device settings, so there
        # the steps below run on the test scene instead.
        live_source = 'scene' if args.engine == 'webkit' else 'camera'
        page.evaluate('window.workerFrames.length = 0; window.workerConfigs.length = 0')
        page.locator(f'[data-source="{live_source}"]').click()
        live_started = "window.workerConfigs.length === 2 && window.workerFrames.length >= 16"
        try:
            page.wait_for_function(live_started, timeout=60000)
        except PlaywrightTimeoutError:
            # What the page reached, so a timeout says which half of the condition failed.
            print(f'{live_source} wait timed out:', page.evaluate(
                "JSON.stringify({configs: window.workerConfigs.map(c => [c.codec, c.width, c.fps, c.keyInterval]),"
                " frames: window.workerFrames.length})"))
            raise
        if live_source == 'camera':
            assert page.locator('#source-name').inner_text() == 'Webcam'
        assert not errors, errors
        assert page.locator('.rate-status').nth(0).inner_text().startswith('Target 300 kbps')
        page.locator('#pause').click()
        # Pausing stops capture at the next instant both views code; the frames already
        # sent still complete, however long that takes under load. Once they have,
        # nothing more arrives.
        page.wait_for_function("document.querySelector('#pause').textContent === 'Resume' && window.framesInFlight() === 0", timeout=60000)
        # The counts catch up with the last frame within panel.js METRICS_INTERVAL_MS (250 ms).
        page.wait_for_timeout(300)
        frozen = page.locator('.frame-count').all_inner_texts()
        page.wait_for_timeout(600)
        assert page.locator('.frame-count').all_inner_texts() == frozen
        assert page.evaluate('window.framesInFlight()') == 0
        # A key frame requested while paused is the next frame each view codes.
        before = page.evaluate('window.workerFrames.length')
        page.locator('details.more > summary').click()
        page.locator('#keyframe').click()
        page.locator('#pause').click()
        first_after_key = f'''new Map(window.workerFrames.slice({before}).reverse().map(f => [f.view, f.key]))'''
        page.wait_for_function(f'{first_after_key}.size === 2', timeout=60000)
        assert page.evaluate(f'[...{first_after_key}.values()]') == [True, True]
        page.locator('.target-rate').nth(0).fill('300')
        page.locator('.target-rate').nth(0).dispatch_event('change')
        page.wait_for_function("document.querySelector('.rate-status').textContent.startsWith('Target 300 kbps')")
        page.locator('#pause').click()
        page.wait_for_timeout(500)
        streams = []
        for i, fourcc in enumerate((b'VP90', b'AV02')):
            with page.expect_download() as event:
                page.locator('.download').nth(i).click()
            download = event.value
            data = Path(download.path()).read_bytes()
            assert data[:4] == b'DKIF' and data[8:12] == fourcc
            assert struct.unpack_from('<HH', data, 12) == (384, 216)
            offset, count, last = 32, 0, -1
            while offset < len(data):
                size, timestamp = struct.unpack_from('<IQ', data, offset)
                offset += 12
                assert size and offset + size <= len(data) and timestamp > last
                offset += size
                count += 1
                last = timestamp
            assert offset == len(data) and count >= 8
            streams.append({'codec':fourcc.decode(), 'frames':count, 'bytes':len(data)})
            download.delete()
        # VVC in both views (A Default, B Fast) on the built-in scene, drawn with WebGL2:
        # stats, zoom, the Annex-B downloads, and B as the Original.
        for picker in page.locator('.codec-picker').all():
            picker.select_option('vvc')
        page.locator('.preset').nth(1).select_option('fast')
        page.locator('[data-source="scene"]').click()
        # Changed while paused, the comparison restarts paused on the scene's first
        # instant both views show (app.js "Stepping and seeking"); Resume plays it.
        page.wait_for_function("window.workerConfigs.slice(-2).every(c => c.codec === 'vvc') && document.querySelector('#runtime-label').textContent === 'Paused'", timeout=60000)
        page.locator('#pause').click()
        page.evaluate('window.workerFrames.length = 0')
        # Each view has decoded at least the 8 pictures its download is checked for below
        # (one coded picture per decoded frame: no frame is held or delivered with another).
        # A total over both views was not enough: 12 frames, 6 a view, left the pictures to
        # whatever arrived before the pause, and one view's stream once had 7.
        page.wait_for_function("""window.workerConfigs.slice(-2).every(c => c.codec === 'vvc') && (() => {
          const perView = new Map(); for (const f of window.workerFrames) perView.set(f.view, (perView.get(f.view) || 0) + 1);
          return perView.size === 2 && [...perView.values()].every(n => n >= 8); })()""", timeout=60000)
        assert page.evaluate(f"window.workerFrames.every(f => f.format === '{frame_format}' && f.width === 384 && f.height === 216)")
        assert [(c['codec'], c['preset']) for c in page.evaluate('window.workerConfigs')[-2:]] == [('vvc', 'medium'), ('vvc', 'fast')]
        assert all(float(t) > 20 for t in page.locator('[data-metric="psnr"]').all_inner_texts())
        assert all(t.startswith('Target 300 kbps · QP') for t in page.locator('.rate-status').all_inner_texts())
        page.locator('.viewport').nth(0).dblclick(position={'x': 100, 'y': 60})  # at fit: nothing to reset
        assert page.evaluate("[...document.querySelectorAll('.zoom-chip')].every(c => c.hidden)")
        page.locator('#pause').click()
        page.wait_for_timeout(500)
        for i in range(2):
            with page.expect_download() as event:
                page.locator('.download').nth(i).click()
            download = event.value
            assert download.suggested_filename.endswith('-vvc.vvc')
            data = Path(download.path()).read_bytes()
            # H.266 NAL unit types (§7.4.2.2): the key access unit opens with SPS (15)
            # and PPS (16); IDR_N_LP (8) and TRAIL (0) pictures follow.
            types = [data[i + 4] >> 3 for i in range(len(data) - 4) if data[i:i + 3] == b'\0\0\1']
            assert data[:4] == b'\0\0\0\1' and types[:2] == [15, 16] and 8 in types
            pictures = sum(t < 12 for t in types)
            assert pictures >= 8
            streams.append({'codec':'VVC', 'frames':pictures, 'bytes':len(data)})
            download.delete()
        page.locator('#pause').click()
        # B shows the original (an Original view: no encoder or decoder, web/tests/original-view.py
        # checks its pixels), then goes live again.
        page.locator('.view-source [data-view-source="original"]').nth(1).click()
        page.wait_for_function("document.querySelectorAll('.frame-badge')[1].textContent.startsWith('ORIGINAL · UNCOMPRESSED')", timeout=60000)
        assert 'original-worker.js' in page.evaluate('window.workerScripts')
        assert page.locator('.version').nth(1).locator('.metrics').is_hidden()
        page.locator('.view-source [data-view-source="live"]').nth(1).click()
        page.wait_for_function("document.querySelectorAll('.frame-badge')[1].textContent.startsWith('WASM DECODED')", timeout=60000)
        for picker in page.locator('.resolution').all():
            picker.select_option('640x360')
        page.wait_for_function('window.workerFrames.some(x=>x.width===640 && x.height===360)', timeout=60000)
        assert page.evaluate('window.workerConfigs.length>=4 && window.workerConfigs.every(c=>c.keyInterval===300)')
        # The queue stays bounded (pipeline.js MAX_FRAMES_IN_FLIGHT).
        max_in_flight = page.evaluate('window.maxInFlight')
        assert 1 <= max_in_flight <= 4, max_in_flight
        summary = {'status':'pass','max_frames_in_flight':max_in_flight,'engine':args.engine,'browser':browser.version,'simd':not args.no_simd,
                   'module':page.evaluate("import('./wasm.js').then(m => m.BUILD.name)"),'source':f'{args.engine} synthetic webcam' if live_source == 'camera' else 'test scene (no webcam in this engine)','autostart_clip':True,'startup_lookahead':True,
                   'streams':streams,'decoded_frames':page.evaluate('window.workerFrames.length'),
                   # Frames the encoder held as repeats (frame hold): shown, with nothing coded.
                   'repeated_frames':page.evaluate('window.repeatFrames || 0'),
                   'pause_resume':True,'forced_keys':True,'live_cbr_change':True,'gop_seconds':30,
                   'resolution_recreation':True,'pre_encoded_view':True,'pause_on_common_instant':True,'webgl2_display':webgl,'vvc_scene_original_view':True,'zoom':True,'av1_film_grain':True,'advanced_overrides':True,'clip_variants':True}
        # A GL context that stays lost falls back to the CPU path on a fresh canvas (VVC in
        # both views here); the magnifier follows it.
        if webgl:
            page.evaluate("document.querySelector('.viewport canvas').getContext('webgl2').getExtension('WEBGL_lose_context').loseContext()")
            page.wait_for_function("document.querySelector('.viewport').dataset.display === 'cpu'")
            before = page.evaluate('window.workerFrames.length')
            page.wait_for_function(f"window.workerFrames.slice({before}).filter(f => f.format === 'rgba').length >= 2", timeout=60000)
        # The zoom follows the new canvas.
        page.locator('.viewport').nth(0).focus()
        page.keyboard.press('+')
        page.wait_for_function("[...document.querySelectorAll('.viewport canvas')].every(c => c.style.transform.includes('scale(1.5)'))", timeout=5000)
        assert not errors, errors
        context.close()
        browser.close()
        # Automatic choice: software GL (SwiftShader, the default here) and no WebGL both give the
        # CPU path. Chromium only: the flags are its own, and other engines' headless GL differs.
        if args.engine == 'chromium':
            for flags in ([], ['--disable-webgl']):
                browser = p.chromium.launch(headless=True, args=flags)
                page = browser.new_page()
                page.on('pageerror', lambda error: errors.append(str(error)))
                page.goto(f'http://127.0.0.1:{server.server_port}/')
                page.wait_for_function("[...document.querySelectorAll('.frame-badge')].every(b => b.textContent.includes('#3'))", timeout=60000)
                assert page.evaluate("[...document.querySelectorAll('.viewport')].map(v => v.dataset.display)") == ['cpu', 'cpu']
                assert not errors, errors
                browser.close()
            summary |= {'software_gl_fallback': True, 'no_webgl_fallback': True}
            summary['rtp'] = rtp_scenarios(p)
        print(json.dumps(summary | {'context_loss_fallback':webgl}))
except Exception:
    print('page errors:', errors, file=sys.stderr)
    print('last page notices, session lines and lifecycle trace:', *notices[-40:], sep='\n  ', file=sys.stderr)
    raise
finally:
    server.shutdown()
    server.server_close()
