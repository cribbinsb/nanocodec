// The MP4 reader behind exact clip decoding (mp4.js): a file it cannot read is null
// (the page then plays it in a <video>), never an exception that stops the comparison.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readMp4 } from '../mp4.js';

/** An MP4 box: 32-bit size, four-character type, payload. */
function box(type, ...payloads) {
  const payload = payloads.flatMap(p => [...p]);
  const out = new Uint8Array(8 + payload.length), view = new DataView(out.buffer);
  view.setUint32(0, out.length);
  out.set([...type].map(c => c.charCodeAt(0)), 4);
  out.set(payload, 8);
  return out;
}

test('a video track without a media header is not read (null), not a TypeError', () => {
  const hdlr = box('hdlr', new Uint8Array(8), [...'vide'].map(c => c.charCodeAt(0)), new Uint8Array(12));
  const file = box('moov', box('trak', box('mdia', hdlr)));
  assert.equal(readMp4(file), null);
});

test('a file without a movie box is null', () => {
  assert.equal(readMp4(box('free', new Uint8Array(4))), null);
});
