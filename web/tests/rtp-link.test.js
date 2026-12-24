// The RTP link's own counts and times (rtp-link.js).
// The page's RTP timestamps are the packetizer's (nc-rtp `rtp_timestamp`): the decode worker finds
// a received picture's source by them, and one that differs is shown without a PSNR.
import test from 'node:test';
import assert from 'node:assert/strict';
import { RtpLink, rtpTimestamp, timestampMs } from '../rtp-link.js';
import { tickAt, tickMs } from '../timeline.js';

// `rtp_timestamp` in integers: microseconds times 90 000, divided by a million, rounded down.
const packetized = ms => Number(BigInt(Math.round(ms * 1000)) * 90_000n / 1_000_000n % (1n << 32n));

test('RTP timestamps round down, as the packetizer writes them', () => {
  assert.deepEqual([0, 1, 2, 3, 4].map(tick => rtpTimestamp(tickMs(tick))), [0, 2999, 6000, 9000, 11999]);
});
test('every tick of an hour, and past the 32-bit wrap, has the packetizer\'s timestamp', () => {
  const HOUR = 30 * 3600, WRAPPED = 14 * HOUR;
  for (const start of [0, WRAPPED]) for (let tick = start; tick < start + HOUR; tick++) {
    const ms = tickMs(tick);
    assert.equal(rtpTimestamp(ms), packetized(ms), `tick ${tick}`);
  }
});
test('a timestamp gives back its tick', () => {
  for (let tick = 0; tick < 3000; tick++) assert.equal(tickAt(timestampMs(rtpTimestamp(tickMs(tick)))), tick);
});

test('a link is settled once every packet has arrived and the last frame sent is no longer waited for', () => {
  const made = link(0, { mode: 'lossy', delayMs: 50, jitterMs: 0, mtu: 1200 });
  made.send({ packets: [new Uint8Array(100).buffer], layers: [[0, 0]] }, 1000, true);
  assert.equal(made.settledAt(1049), false);
  assert.equal(made.settledAt(2000), false, 'the packet has not been taken yet');
  assert.equal(made.network.due(1050).length, 1);
  assert.equal(made.settledAt(1050), false, 'the receiver would still wait for a missing one');
  assert.equal(made.settledAt(1055), true);
});

/** A link whose receiver has nothing to report, for frames that may be sent `codingDelayMs` after their time. */
function link(codingDelayMs, { mode = 'rtp', ...network } = {}) {
  class RtpReceiver { dropped_units = 0; lost_frames() { return []; } keyframe_needed() { return false; } }
  const settings = { mode, network, sfu: { spatial: 0, temporal: 0 }, resilience: { ltr: false, keyRequests: true } };
  const made = new RtpLink({ RtpReceiver }, 'h264', settings, { spatialLayers: 1, temporalLayers: 1 }, 1000 / 15, codingDelayMs);
  made.now = 0;
  return made;
}
test('every picture that arrives at one capture is counted as decoded, with and without a frame of delay', () => {
  for (const codingDelayMs of [0, 1000 / 15]) {
    const made = link(codingDelayMs);
    for (const units of [[[0]], [], [[1], [2]], [], [[3], [4]]]) made.feedback(units, false);
    assert.equal(made.counts.framesDecoded, 5);
  }
});
test('a picture of two spatial layers is one picture decoded', () => {
  const made = link(0);
  for (const units of [[[0, 1]], [[2, 3], [4, 5]]]) made.feedback(units, false);
  assert.equal(made.counts.framesDecoded, 3);
});
