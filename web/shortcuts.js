// The demo page's keyboard shortcuts: which key does what (`shortcutFor`), the
// help shown for them (`SHORTCUTS`, the page's `?` panel), and where keys are
// left alone (`typingIn`). The actions themselves live in app.js.
//
// Keys are not taken while focus is in a form field (a number, a slider or a
// picker uses arrows itself), with Ctrl, Alt or Meta held (browser shortcuts),
// or for Space on a focused button or menu (Space activates it, as it should).

/** Frames a jump moves (Shift+arrow, `[` / `]`). */
export const JUMP_FRAMES = 10;

/** The shortcuts, in the order the help lists them: keys shown, what they do, the action. */
export const SHORTCUTS = [
  { keys: ['Space', 'K'], help: 'pause / play', action: 'toggle' },
  { keys: ['→', '.'], help: 'next frame (the first press pauses)', action: 'forward' },
  { keys: ['←', ','], help: 'previous frame (re-encodes up to it)', action: 'back' },
  { keys: ['Shift+→', ']'], help: `${JUMP_FRAMES} frames on`, action: 'jumpForward' },
  { keys: ['Shift+←', '['], help: `${JUMP_FRAMES} frames back`, action: 'jumpBack' },
  { keys: ['Home'], help: 'back to the start', action: 'home' },
  { keys: ['1'], help: 'hold: both views show A (a tap keeps it)', action: 'flipA' },
  { keys: ['2'], help: 'hold: both views show B (a tap keeps it)', action: 'flipB' },
  { keys: ['L'], help: 'next layout (side by side, stacked, A or B large, wipe)', action: 'layout' },
  { keys: ['A'], help: 'analysis on / off', action: 'analysis' },
  { keys: ['?'], help: 'show / hide these keys', action: 'help' },
];

// event.key -> action; arrows also by Shift.
const BY_KEY = {
  ' ': 'toggle', k: 'toggle', K: 'toggle',
  '.': 'forward', ',': 'back', ']': 'jumpForward', '[': 'jumpBack',
  Home: 'home', 1: 'flipA', 2: 'flipB', l: 'layout', L: 'layout', a: 'analysis', A: 'analysis', '?': 'help',
};
const ARROWS = { ArrowRight: ['forward', 'jumpForward'], ArrowLeft: ['back', 'jumpBack'] };

/** Whether a key on `target` belongs to it: a form field, or an editable element. */
export function typingIn(target) {
  return Boolean(target?.closest?.('input, select, textarea, [contenteditable=""], [contenteditable="true"]'));
}

/**
 * The action of a keydown `event` (`SHORTCUTS` action names), or null when the
 * page leaves the key alone (see the file comment).
 */
export function shortcutFor(event) {
  if (event.ctrlKey || event.altKey || event.metaKey || event.defaultPrevented || typingIn(event.target)) return null;
  if (event.key === ' ' && event.target?.closest?.('button, summary')) return null;
  const arrow = ARROWS[event.key];
  if (arrow) return arrow[event.shiftKey ? 1 : 0];
  return BY_KEY[event.key] ?? null;
}

/** The help line: every shortcut as "keys what" (the page's `?` panel and the Pause button's tooltip). */
export function shortcutHelp() {
  return SHORTCUTS.map(({ keys, help }) => `${keys.join(' or ')}: ${help}`).join(' · ');
}
