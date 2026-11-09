#!/usr/bin/env python3
"""Bounded real Chromium demo smoke with synthetic webcam, isolated HTTP/profile."""
import functools
import http.server
import json
from pathlib import Path
import struct
import threading
from playwright.sync_api import sync_playwright

web = Path(__file__).resolve().parents[1]
class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *_):
        pass

server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), functools.partial(Quiet, directory=str(web)))
threading.Thread(target=server.serve_forever, daemon=True).start()
try:
    with sync_playwright() as p:
        browser = p.chromium.launch(headless=True, args=['--use-fake-device-for-media-stream', '--use-fake-ui-for-media-stream'])
        context = browser.new_context(accept_downloads=True)
        page = context.new_page()
        errors = []
        page.on('pageerror', lambda error: errors.append(str(error)))
        page.add_init_script('''window.workerFrames=[];window.workerConfigs=[];
          const Original=Worker;window.Worker=class extends Original {
            constructor(...args){super(...args);this.addEventListener('message', e=>{
              const d=e.data;if(d.held)window.heldFrames=(window.heldFrames||0)+1;
              if(d.rgba)window.workerFrames.push({key:d.key,width:d.width,height:d.height,packet:d.packet.length,previous:!!d.previous});
            });}
            postMessage(d,...rest){if(d.config)window.workerConfigs.push(d.config);super.postMessage(d,...rest);}
          };''')
        page.goto(f'http://127.0.0.1:{server.server_port}/')
        # The page opens already comparing the default sample clip, without a user gesture.
        page.wait_for_function('window.workerFrames.length >= 4', timeout=60000)
        assert page.locator('#clip-credit').is_visible()
        assert page.evaluate("!document.querySelector('#input-video').paused")
        # H.264 and AV1 under CBR hold frame 0 back for the start-up lookahead,
        # then deliver it with frame 1.
        assert page.evaluate('window.heldFrames') == 2
        assert page.evaluate('window.workerFrames.filter(f => f.previous).length') == 2
        autostart_configs = page.evaluate('window.workerConfigs')
        assert all(c['targetKbps'] == 300 and c['keyInterval'] == 30 * c['fps'] for c in autostart_configs)
        # Magnifier: a tap on version B pins one region; every pane (A, B, original) gets pixels.
        page.locator('.loupe-toggle').click()
        page.locator('.viewport canvas').nth(1).click(position={'x': 100, 'y': 60})
        assert page.locator('.loupe-pin').get_attribute('aria-pressed') == 'true'
        page.wait_for_timeout(300)
        assert page.evaluate("""[...document.querySelectorAll('.loupe-panes canvas')].every(c =>
          c.getContext('2d').getImageData(0, 0, c.width, c.height).data.some((v, i) => i % 4 === 3 && v))""")
        page.locator('.loupe-toggle').click()
        page.locator('#start').click()  # stop the clip before configuring the webcam run
        page.evaluate('window.workerFrames.length = 0; window.workerConfigs.length = 0')
        page.locator('.codec-picker').nth(0).select_option('vp9')
        page.locator('.codec-picker').nth(1).select_option('av2')
        page.locator('#resolution').select_option('384x216')
        page.locator('#fps').select_option('10')
        for picker in page.locator('.gop').all():
            picker.select_option('30')
        page.locator('[data-source="camera"]').click()
        page.locator('#start').click()
        page.wait_for_function('window.workerFrames.length >= 16', timeout=60000)
        assert not errors, errors
        assert page.locator('.rate-status').nth(0).inner_text().startswith('Target 300 kbps')
        page.locator('#pause').click()
        page.wait_for_timeout(500)  # allow the one in-flight pair to complete
        frozen = page.locator('.frame-count').all_inner_texts()
        page.wait_for_timeout(600)
        assert page.locator('.frame-count').all_inner_texts() == frozen
        before = page.evaluate('window.workerFrames.length')
        page.locator('#keyframe').click()
        page.locator('#pause').click()
        page.wait_for_function(f'window.workerFrames.length >= {before + 4}')
        assert page.evaluate(f'window.workerFrames.slice({before},{before + 2}).every(x=>x.key)')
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
        page.locator('#resolution').select_option('640x360')
        page.wait_for_function('window.workerFrames.some(x=>x.width===640 && x.height===360)', timeout=60000)
        assert page.evaluate('window.workerConfigs.length>=4 && window.workerConfigs.every(c=>c.keyInterval===300)')
        assert not errors, errors
        print(json.dumps({'status':'pass','browser':browser.version,'source':'Chromium synthetic webcam','autostart_clip':True,'startup_lookahead':True,
                          'streams':streams,'decoded_frames':page.evaluate('window.workerFrames.length'),
                          'pause_resume':True,'forced_keys':True,'live_cbr_change':True,'gop_seconds':30,
                          'resolution_recreation':True}))
        context.close()
        browser.close()
finally:
    server.shutdown()
    server.server_close()
