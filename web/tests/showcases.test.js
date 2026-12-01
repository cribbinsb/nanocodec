// The one-click showcases (showcases.js): every view is one of the four kinds, a matched
// view sits beside a stream, and live settings are ones the page offers.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { SHOWCASES } from '../showcases.js';
import { CODECS } from '../codecs.js';
import { RESOLUTIONS, RATE_LIMITS_KBPS } from '../view-settings.js';
import { FRAME_RATES } from '../timeline.js';
import { LAYERS } from '../analysis.js';

const streams = JSON.parse(readFileSync(new URL('../streams-ref/manifest.json', import.meta.url))).streams;

test('every showcase is two views the page can show', () => {
  for (const { id, views, analysis = [] } of SHOWCASES) {
    assert.equal(views.length, 2, id);
    for (const [i, view] of views.entries()) {
      const kinds = ['stream', 'match', 'original', 'live'].filter(kind => kind in view);
      assert.equal(kinds.length, 1, `${id} view ${i}`);
      if (view.stream) assert.ok(streams.some(s => s.id === view.stream), `${id}: no stream ${view.stream}`);
      if (view.match) assert.ok(views[1 - i].stream, `${id}: a matched view needs a stream beside it`);
      if (view.live) {
        const { codec, width, height, fps, kbps, spatialLayers = 1 } = view.live;
        assert.ok(codec in CODECS && RESOLUTIONS.some(([w, h]) => w === width && h === height) && FRAME_RATES.includes(fps), id);
        assert.ok(kbps >= RATE_LIMITS_KBPS.min && kbps <= RATE_LIMITS_KBPS.max, id);
        assert.ok(spatialLayers === 1 || CODECS[codec].spatialLayers.includes(spatialLayers), id);
      }
    }
    for (const layer of analysis) assert.ok(LAYERS.includes(layer), `${id}: ${layer}`);
  }
});
