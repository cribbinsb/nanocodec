// The MP4 reader behind exact clip decoding (mp4.js): a file it cannot read is null
// (the page then plays it in a <video>), never an exception that stops the comparison.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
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

/** The track `readMp4` finds in fixture `name` (tests/data: 64x64, 6 frames, coded by ffmpeg). */
const fixture = name => readMp4(new Uint8Array(readFileSync(new URL(`./data/${name}`, import.meta.url))));

test('HEVC, AV1 and VP9 tracks give WebCodecs codec strings and their configuration records', () => {
  const hevc = fixture('mp4-hevc-64x64.mp4'), av1 = fixture('mp4-av1-64x64.mp4'), vp9 = fixture('mp4-vp9-64x64.mp4');
  // HEVC Main, profile compatibility flags 1 and 2 (bit-reversed: 6), level 3 (30), progressive and frame-only constraints.
  assert.equal(hevc.codec, 'hvc1.1.6.L30.90');
  assert.equal(av1.codec, 'av01.0.00M.08');
  assert.equal(vp9.codec, 'vp09.00.10.08');
  for (const track of [hevc, av1, vp9]) assert.deepEqual([track.width, track.height, track.samples.length], [64, 64, 6]);
  assert.ok(hevc.description.length > 0 && av1.description.length > 0);
  assert.equal(vp9.description, undefined);
});
