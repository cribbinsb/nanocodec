// View B's metric deltas against view A (deltas.js).
import test from 'node:test';
import assert from 'node:assert/strict';
import { comparable, metricDeltas } from '../deltas.js';

test('deltas: smaller stream, faster encode, slower decode, better PSNR', () => {
  const d = metricDeltas({ bitrate: 400, encode: 14, decode: 2, psnr: 38.1 }, { bitrate: 352, encode: 10, decode: 3, psnr: 38.9 });
  assert.deepEqual(d.bitrate, { text: '−12 %', better: true });
  assert.deepEqual(d.encode, { text: '1.4× faster', better: true });
  assert.deepEqual(d.decode, { text: '1.5× slower', better: false });
  assert.deepEqual(d.psnr, { text: '+0.80 dB', better: true });
});

test('a missing number gives no delta (a pre-encoded view has no encode time)', () => {
  assert.equal(metricDeltas({ bitrate: 400, encode: null, decode: 2, psnr: 38 }, { bitrate: 400, encode: 10, decode: 2, psnr: 38 }).encode, null);
});

test('only views of one size and rate, both coding, compare', () => {
  const a = { source: 'reference', width: 854, height: 480, fps: 30 };
  assert.ok(comparable(a, { ...a, source: 'live' }));
  assert.ok(!comparable(a, { ...a, fps: 15 }));
  assert.ok(!comparable(a, { ...a, source: 'original' }));
});
