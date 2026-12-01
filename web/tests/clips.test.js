// The hosted clip files' video bitrates (mp4.js trackKbps), which the views compare
// their target with (view-settings.js overSourceShare): checked against the files'
// own media data, and the note's threshold; no pre-encoded stream codes a clip file at
// more than half its bitrate (tools/web/recut-clips.py makes the files heavy enough).
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { existsSync } from 'node:fs';
import { CLIPS, clipHeights, clipUrl } from '../clips.js';
import { readMp4, trackKbps } from '../mp4.js';
import { SOURCE_RATE_SHARE, overSourceShare } from '../view-settings.js';

const manifest = JSON.parse(readFileSync(new URL('../streams-ref/manifest.json', import.meta.url)));

const clipFile = (id, height) => readFileSync(new URL(`../clips/${id}-${height}p.mp4`, import.meta.url));

/** The payload bytes of the file's top-level `mdat` boxes: a video-only file's samples. */
function mdatBytes(bytes) {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let total = 0;
  for (let at = 0; at < bytes.length;) {
    const size = view.getUint32(at), type = String.fromCharCode(...bytes.subarray(at + 4, at + 8));
    if (type === 'mdat') total += size - 8;
    at += size;
  }
  return total;
}

test('a clip file\'s bitrate is its media data over its playing time', () => {
  for (const clip of CLIPS) {
    for (const height of clipHeights(clip)) {
      const bytes = clipFile(clip.id, height), track = readMp4(bytes);
      const expected = mdatBytes(bytes) * 8 / (track.samples.length / clip.fps) / 1000;
      assert.ok(Math.abs(trackKbps(track, clip.fps) - expected) < 1e-6 * expected, `${clip.id} ${height}p`);
    }
  }
});

test('a target over half the source rate is flagged; an unknown source rate is not', () => {
  assert.equal(overSourceShare(500, 1000), false);
  assert.equal(overSourceShare(510, 1000), true);
  assert.equal(overSourceShare(5000, null), false);
});

test('every pre-encoded stream codes its clip file at most at half the file\'s bitrate', () => {
  for (const entry of manifest.streams) {
    const clip = CLIPS.find(c => c.id === entry.clip);
    const bytes = readFileSync(new URL(`../${clipUrl(clip, entry.height)}`, import.meta.url));
    const kbps = trackKbps(readMp4(bytes), clip.fps);
    assert.ok(entry.targetKbps <= SOURCE_RATE_SHARE * kbps, `${entry.id}: ${entry.targetKbps} kbps on a ${kbps.toFixed(0)} kbps file`);
  }
});

test('each clip ships exactly the heights clips.js names (a 1080p file only where it says so)', () => {
  for (const clip of CLIPS) {
    for (const height of [360, 720, 1080]) {
      const exists = existsSync(new URL(`../clips/${clip.id}-${height}p.mp4`, import.meta.url));
      assert.equal(exists, clipHeights(clip).includes(height), `${clip.id} ${height}p`);
    }
  }
});

test('a view reads the smallest rendition at least its height, else the largest', () => {
  const hd = CLIPS.find(clip => clipHeights(clip).includes(1080)), sd = CLIPS.find(clip => !clipHeights(clip).includes(1080));
  assert.equal(clipUrl(hd, 1080), `clips/${hd.id}-1080p.mp4`);
  assert.equal(clipUrl(hd, 540), `clips/${hd.id}-720p.mp4`);
  assert.equal(clipUrl(sd, 1080), `clips/${sd.id}-720p.mp4`);
});
