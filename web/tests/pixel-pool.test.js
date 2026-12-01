// The display buffer pool (pixel-pool.js): buffers of the current size are reused
// after a size change (an SVC layer switch, a GL -> CPU fallback) instead of
// stale sizes filling the pool.
import test from 'node:test';
import assert from 'node:assert/strict';
import { PixelPool } from '../pixel-pool.js';

test('a returned buffer of the asked size is reused', () => {
  const pool = new PixelPool(5), first = pool.take(16);
  pool.give(first.buffer);
  assert.equal(pool.take(16).buffer, first.buffer);
});

test('after a size change the new size is reused, not allocated every frame', () => {
  const pool = new PixelPool(5);
  // Five buffers of the old size come back after the switch.
  for (let i = 0; i < 5; i++) pool.give(new ArrayBuffer(16));
  const shown = pool.take(8);
  pool.give(shown.buffer);
  assert.equal(pool.take(8).buffer, shown.buffer);
  assert.ok(pool.spare.every(p => p.length === 8));
});

test('the pool keeps at most its capacity, newest first', () => {
  const pool = new PixelPool(2), buffers = [1, 2, 3].map(() => new ArrayBuffer(4));
  for (const buffer of buffers) pool.give(buffer);
  assert.deepEqual(pool.spare.map(p => p.buffer), buffers.slice(1));
});
