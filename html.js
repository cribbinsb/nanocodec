// Small helpers for the page's HTML templates (panel.js, link-panel.js, advanced.js):
// text made safe to put in markup or an attribute, a <select>'s options, and a control
// that does not apply.

/** `text` with the characters markup and attribute values give meaning to escaped. */
export const escapeHtml = text => String(text).replace(/[&<>"]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);

/** `<option>`s of `items` (`[value, label]`), `selected` chosen; values and labels escaped. */
export const options = (items, selected) => items.map(([value, label]) =>
  `<option value="${escapeHtml(value)}"${String(value) === String(selected) ? ' selected' : ''}>${escapeHtml(label)}</option>`).join('');

/** Disable `controls` inside `box` (kept in place, dimmed, with `why` as its tooltip) or enable them (with `tip`). */
export function inapplicable(box, controls, off, why, tip = '') {
  for (const control of controls) control.disabled = off;
  box.classList.toggle('inapplicable', off);
  box.title = off ? why : tip;
}
