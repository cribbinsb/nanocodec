// Pre-encoded reference streams (reference.js, view-settings.js): the generated
// manifest is complete and every stream can be matched live by the other view;
// the loader picks and decodes the right frames on the shared timeline.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, statSync } from 'node:fs';
import { CLIPS } from '../clips.js';
import { fetchStream, framesToDecode, referenceStream, streamFrameAtTick } from '../reference.js';
import { matchProblems, matchingSettings } from '../view-settings.js';
import { tickStep } from '../timeline.js';

const directory = new URL('../streams-ref/', import.meta.url);
const manifest = JSON.parse(readFileSync(new URL('manifest.json', directory)));
// Clips whose terms allow shipping re-encodes (web/clips/ATTRIBUTION.md): no
// Netflix (CC BY-NC-ND: no derivatives) and no SVT Multi Format.
const SHIPPABLE = /^(xiph-|tos-|bbb-|svt-(waterfall|midnight-sun|smoke-sauna)$)/;
// GitHub Pages refuses files over 100 MB; the whole set stays far below it.
const MAX_SET_BYTES = 100 * 1024 * 1024;

test('every manifest stream exists, is described and can be matched live', () => {
  assert.ok(manifest.streams.length > 0);
  let total = 0;
  for (const entry of manifest.streams) {
    assert.deepEqual(matchProblems(entry, CLIPS.map(c => c.id)), [], entry.id);
    assert.match(entry.clip, SHIPPABLE, entry.id);
    assert.equal(statSync(new URL(entry.file, directory)).size, entry.bytes, entry.id);
    for (const field of ['command', 'label']) assert.ok(entry[field], `${entry.id}: ${field}`);
    assert.ok(entry.version.version, `${entry.id}: version`);
    assert.ok(entry.actualKbps > 0 && entry.frames * tickStep(entry.fps) === entry.loopTicks, entry.id);
    total += entry.bytes;
  }
  assert.ok(total < MAX_SET_BYTES, `${total} bytes`);
});

test('the set is varied: content groups, encoders, sizes, frame rates and rates', () => {
  const distinct = key => new Set(manifest.streams.map(key)).size;
  assert.ok(distinct(e => CLIPS.find(c => c.id === e.clip).group) >= 4);
  assert.ok(distinct(e => e.encoder) >= 8);
  assert.ok(distinct(e => e.height) >= 4);
  assert.ok(distinct(e => e.fps) >= 3);
});

test('matching sets the stream\'s size, rate, buffer and key interval', () => {
  const entry = manifest.streams[0];
  const settings = matchingSettings(entry);
  assert.equal(settings.width, entry.width); assert.equal(settings.fps, entry.fps);
  assert.equal(settings.targetKbps, entry.targetKbps); assert.equal(settings.rateMode, 'cbr');
  assert.equal(settings.codec, entry.codec);
  assert.ok(matchProblems({ ...entry, fps: 25 }, [entry.clip]).includes('25 fps is not offered'));
  assert.deepEqual(matchProblems({ ...entry, clip: 'netflix-tango' }, [entry.clip]), ['clip netflix-tango is not a hosted sample clip']);
});

test('a stream shows its frame for each tick it codes and catches up on skipped ones', () => {
  const stream = { step: 2, loopTicks: 300 };
  assert.equal(streamFrameAtTick(stream, 4), 2);
  assert.equal(streamFrameAtTick(stream, 5), null);
  assert.equal(streamFrameAtTick(stream, 302), 1);
  assert.deepEqual(framesToDecode(null, 0), [0]);
  assert.deepEqual(framesToDecode(3, 6), [4, 5, 6]);
  // After a loop the decoder restarts from the key frame.
  assert.deepEqual(framesToDecode(148, 1), [0, 1]);
});

test('the loader checks the frame count and reports fetch progress and errors', async () => {
  const entry = manifest.streams[0];
  const bytes = readFileSync(new URL(entry.file, directory));
  const progress = [];
  const response = { ok: true, body: new Blob([bytes]).stream() };
  const fetched = await fetchStream(entry, fraction => progress.push(fraction), async () => response);
  assert.equal(progress.at(-1), 1);
  const stream = referenceStream(entry, fetched);
  assert.equal(stream.packets.length, entry.frames);
  assert.throws(() => referenceStream({ ...entry, frames: entry.frames + 1 }, fetched));
  await assert.rejects(fetchStream(entry, () => {}, async () => ({ ok: false, status: 404 })), /HTTP 404/);
  await assert.rejects(fetchStream(entry, () => {}, async () => { throw new TypeError('offline'); }), /network error/);
  const short = { ok: true, body: new Blob([bytes.subarray(0, 100)]).stream() };
  await assert.rejects(fetchStream(entry, () => {}, async () => short), /truncated/);
});
