import test from 'node:test';
import assert from 'node:assert/strict';
import { CAMERA_SETTINGS, withCameraSettings } from '../camera-defaults.js';

test('a live webcam encode gets the noise settings, AV1 also the noise split', () => {
  const av1 = withCameraSettings({ codec: 'av1', overrides: '' });
  assert.deepEqual(av1.overrides.split('\n'), [...CAMERA_SETTINGS, 'planner.noise_split=1']);
  const h264 = withCameraSettings({ codec: 'h264', overrides: '' });
  assert.deepEqual(h264.overrides.split('\n'), CAMERA_SETTINGS);
});

test("the viewer's own settings win and a pre-encoded stream is untouched", () => {
  const own = withCameraSettings({ codec: 'hevc', overrides: 'decision.noise_skip = 0' });
  assert.ok(own.overrides.startsWith('decision.noise_skip = 0'));
  assert.ok(!own.overrides.includes('decision.noise_skip=4'));
  const entry = { entry: {}, codec: 'av1' };
  assert.equal(withCameraSettings(entry), entry);
});
