// The demo page's keyboard shortcuts (shortcuts.js): which key does what, and
// where keys are left to the element that has focus.
import test from 'node:test';
import assert from 'node:assert/strict';
import { SHORTCUTS, shortcutFor, shortcutHelp } from '../shortcuts.js';

// A stand-in for a focused element: `closest` matches the selectors it is listed under.
const element = (...matches) => ({ closest: selector => (matches.some(m => selector.split(', ').includes(m)) ? {} : null) });
const key = (name, extra = {}) => ({ key: name, target: element('body'), ...extra });

test('each key names its action', () => {
  const actions = Object.fromEntries([' ', 'k', 'K', 'ArrowRight', '.', 'ArrowLeft', ',', ']', '[', 'Home', 'l', 'a', '?']
    .map(name => [name, shortcutFor(key(name))]));
  assert.deepEqual(actions, {
    ' ': 'toggle', k: 'toggle', K: 'toggle', ArrowRight: 'forward', '.': 'forward', ArrowLeft: 'back', ',': 'back',
    ']': 'jumpForward', '[': 'jumpBack', Home: 'home', l: 'layout', a: 'analysis', '?': 'help',
  });
  assert.equal(shortcutFor(key('ArrowRight', { shiftKey: true })), 'jumpForward');
  assert.equal(shortcutFor(key('ArrowLeft', { shiftKey: true })), 'jumpBack');
  assert.equal(shortcutFor(key('x')), null);
});

test('keys in form fields, with modifiers or already handled are left alone', () => {
  for (const field of ['input', 'select', 'textarea']) assert.equal(shortcutFor(key('ArrowRight', { target: element(field) })), null, field);
  for (const modifier of ['ctrlKey', 'altKey', 'metaKey']) assert.equal(shortcutFor(key('ArrowLeft', { [modifier]: true })), null, modifier);
  assert.equal(shortcutFor(key('ArrowRight', { defaultPrevented: true })), null);
  // Space activates a focused button or menu; other keys still step there.
  assert.equal(shortcutFor(key(' ', { target: element('button') })), null);
  assert.equal(shortcutFor(key('ArrowRight', { target: element('button') })), 'forward');
});

test('the help lists every action once', () => {
  const actions = SHORTCUTS.map(s => s.action);
  assert.equal(new Set(actions).size, actions.length);
  for (const { keys, help } of SHORTCUTS) assert.ok(shortcutHelp().includes(`${keys.join(' or ')}: ${help}`));
});
