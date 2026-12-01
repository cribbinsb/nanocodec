// The RTP link monitor's event timeline (link-panel.js `timelineEvents`): an ongoing
// freeze is one growing bar, and a freeze longer than the timeline stays drawn.
import test from 'node:test';
import assert from 'node:assert/strict';
import { TIMELINE_MS, timelineEvents } from '../link-panel.js';

test('an ongoing freeze is one bar that grows', () => {
  let events = [];
  for (let now = 1000; now <= 2000; now += 100) events = timelineEvents(events, [{ lane: 'receiver', at: 1000, until: now }], now);
  assert.deepEqual(events, [{ lane: 'receiver', at: 1000, until: 2000 }]);
});

test('a freeze longer than the timeline stays while it lasts; old point events leave', () => {
  const now = 1000 + TIMELINE_MS + 5000;
  const events = timelineEvents([{ lane: 'network', at: 1000 }], [{ lane: 'receiver', at: 1000, until: now }], now);
  assert.deepEqual(events, [{ lane: 'receiver', at: 1000, until: now }]);
});
