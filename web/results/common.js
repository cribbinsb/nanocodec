// Shared helpers of the results pages: loading their data (data/*.json, written by
// tools/bench/preview.py from the benchmark reports), number formatting, and
// building DOM. Every figure a page shows passes through here from that data;
// the pages' HTML holds none of its own. Text from the data is inserted with
// textContent, never as HTML.

export const REPO = 'https://github.com/cribbinsb/nanocodec/blob/main/';

export async function loadData(name) {
  const response = await fetch(`data/${name}.json`);
  if (!response.ok) throw new Error(`data/${name}.json: HTTP ${response.status}`);
  return response.json();
}

const MINUS = '−';

/** A BD-rate in percent with its sign ("−44.7%", "+4.7%", "0"). */
/** The row of `rows` with the lowest finite `value(row)`, or undefined when none has one (a
 *  "no figure" row's null must not sort as 0 and win). */
export function lowestFinite(rows, value) {
  return rows.filter((r) => Number.isFinite(value(r))).sort((a, b) => value(a) - value(b))[0];
}

export function pct(value, digits = 1) {
  if (value === null || value === undefined) return '–';
  if (value === 0) return '0';
  const text = Math.abs(value).toFixed(digits);
  if (Number(text) === 0) return `${(0).toFixed(digits)}%`;
  return `${value < 0 ? MINUS : '+'}${text}%`;
}

/** Frames per second: one decimal below 100, whole numbers above. */
export function fps(value) {
  if (value === null || value === undefined) return '–';
  return value >= 100 ? value.toFixed(0) : value.toFixed(1);
}

export function ratio(value) {
  return value === null || value === undefined ? '–' : `${value.toFixed(2)}×`;
}

/** An element with attributes and children (strings become text nodes). */
export function el(tag, attrs = {}, ...children) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(attrs)) {
    if (value === null || value === undefined || value === false) continue;
    if (key === 'class') node.className = value;
    else if (key === 'text') node.textContent = value;
    else if (key.startsWith('on')) node.addEventListener(key.slice(2), value);
    else node.setAttribute(key, value === true ? '' : value);
  }
  for (const child of children.flat()) {
    if (child === null || child === undefined || child === false) continue;
    node.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return node;
}

/**
 * A table: columns are {label, num?, cell(row) -> string|Node}; rowClass(row)
 * gives each row's class. Wrapped for horizontal scrolling on phones.
 */
export function table(columns, rows, rowClass = () => '') {
  const head = el('tr', {}, columns.map((c) => el('th', { class: c.num ? 'num' : '', scope: 'col' }, c.label)));
  const body = rows.map((row) => el('tr', { class: rowClass(row) },
    columns.map((c) => el('td', { class: c.num ? 'num' : '' }, c.cell(row)))));
  return el('div', { class: 'table-wrap' }, el('table', {}, el('thead', {}, head), el('tbody', {}, body)));
}

/** A segmented control: options [{value, label, disabled?, title?}]; onChange(value). */
export function segmented(name, options, selected, onChange) {
  const group = el('div', { class: 'segmented', role: 'group', 'aria-label': name });
  const buttons = options.map((o) => el('button', {
    type: 'button', 'aria-pressed': String(o.value === selected), disabled: o.disabled, title: o.title,
    'data-value': o.value,
    onclick: () => {
      for (const b of buttons) b.setAttribute('aria-pressed', String(b === buttons[options.indexOf(o)]));
      onChange(o.value);
    },
  }, o.label));
  group.append(...buttons);
  return group;
}

export function control(label, widget) {
  return el('label', { class: 'control' }, el('span', {}, label), widget);
}

/** Long text in a box of fixed height (site.css .fold): `host` shows the first lines of
 *  `children` until the reader opens it with its "Show all" button ("Show less" closes it).
 *  Closed, the box is the same size whatever the text, so the page below does not move when
 *  a selection changes it; a box the reader opened stays open when it is filled again. */
export function fold(host, ...children) {
  const label = (open) => (open ? 'Show less' : 'Show all');
  const open = host.classList.contains('open');
  const toggle = el('button', { type: 'button', class: 'fold-toggle', 'aria-expanded': String(open),
    onclick: () => {
      const now = host.classList.toggle('open');
      toggle.setAttribute('aria-expanded', String(now));
      toggle.textContent = label(now);
    } }, label(open));
  host.classList.add('fold');
  host.replaceChildren(el('div', { class: 'fold-body' }, ...children, toggle));
}

/** The "Data:" line under a table or chart: the checked-in files behind it. */
export function sources(paths) {
  return el('p', { class: 'sources' }, 'Data: ', paths.flatMap((p, i) => [
    i ? ', ' : '', el('a', { href: REPO + p }, el('code', {}, p.replace(/^docs\/results\//, ''))),
  ]));
}

const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

/** A recorded date ("2026-11-26", "2026-11-26 14:08 UTC") as "26 Nov 2026"; other text as it is. */
export function dayName(text) {
  const match = /^(\d{4})-(\d{2})-(\d{2})/.exec(text || '');
  return match ? `${Number(match[3])} ${MONTHS[Number(match[2]) - 1]} ${match[1]}` : text;
}

/** {version, commit} of a binary's identity line ("nanocodec 0.7.0 ce89975ea4706..."): the
 *  release only where the line names one, the commit as the pages show it (9 characters). */
export function identityOf(line) {
  const [name, release, commit] = (line || '').split(/\s+/);
  const named = name === 'nanocodec';
  return { version: named && /^\d+\.\d+/.test(release || '') ? release : null,
    commit: named && /^[0-9a-f]{7,}$/.test(commit || '') ? commit.slice(0, 9) : null };
}

/**
 * The distinct nanocodec builds behind a page. `builds`: one entry per thing the page shows
 * ({version, commit, date, machine, part}; `part` a dataset or series of that machine, any field
 * may be missing). Entries with the same version, commit and date are one build; each build
 * lists where it was used: a machine alone when it covers all of that machine's parts, else
 * "machine: part, part". "nanocodec 0.6.0" is shown as "0.6.0"; a missing field stays null.
 */
export function distinctBuilds(builds) {
  const partsOf = (machine) => new Set(builds.filter((b) => b.machine === machine).map((b) => b.part));
  const groups = new Map();
  for (const b of builds) {
    const build = { version: b.version ? b.version.replace(/^nanocodec\s+/, '') : null, commit: b.commit || null, date: b.date || null };
    const key = JSON.stringify(build);
    if (!groups.has(key)) groups.set(key, { ...build, where: new Map() });
    if (b.machine) {
      const { where } = groups.get(key);
      where.set(b.machine, new Set([...(where.get(b.machine) || []), b.part]));
    }
  }
  if (!groups.size) return [{ version: null, commit: null, date: null, scopes: [] }];
  return [...groups.values()].map(({ where, ...build }) => ({ ...build,
    scopes: [...where].map(([machine, parts]) => (parts.size === partsOf(machine).size ? machine
      : `${machine}: ${[...parts].join(', ')}`)) }));
}

/**
 * The version banner under every results page's title (.version-banner): `lead` ("Results for
 * nanocodec"), each distinct build the page's data records (its version, the line's largest
 * text; where it was used, whenever there is more than one build; its commit and date), then
 * `facts` (" · procedure BP-4.0"). A build whose data records no version says "version not
 * recorded": the banner never supplies a version of its own. Each build is a `.build` span.
 */
export function versionBanner(lead, builds, facts = []) {
  const groups = distinctBuilds(builds);
  document.querySelector('.version-banner').replaceChildren(lead, ...groups.flatMap((g, i) => [
    i ? '; ' : ' ',
    el('span', { class: 'build' },
      g.version ? el('strong', { class: 'version-number' }, g.version) : el('strong', { class: 'not-recorded' }, 'version not recorded'),
      groups.length > 1 && g.scopes.length ? ` (${g.scopes.join('; ')})` : '',
      g.commit ? ` · commit ${g.commit}` : '',
      g.date ? ` · ${dayName(g.date)}` : ''),
  ]), ...facts.map((f) => ` · ${f}`));
  // Only link hashes whose codec sources have been compared with the public tag.
  const release = groups.some(g => /^(a36cdea70|4a6c85e6f)/.test(g.commit));
  if (release) document.querySelector('.version-banner').append(' · ',
    el('a', { href: 'https://github.com/cribbinsb/nanocodec/tree/v0.13.0' }, 'Public release source'),
    ' (build hashes are internal)');
}

/** Report a page that could not load its data, instead of failing silently. */
export function fail(container, error) {
  container.replaceChildren(el('p', { class: 'disclaimer', role: 'alert' },
    `Could not load the results data (${error.message}). `,
    el('a', { href: REPO + 'docs/results/README.md' }, 'The results are also in the repository.')));
  console.error(error);
}

export const CODEC_NAMES = { h264: 'H.264', hevc: 'HEVC', vvc: 'VVC', av1: 'AV1', vp9: 'VP9', av2: 'AV2' };
export const METRIC_NAMES = { j: 'BD-J (PSNR-YUV, VMAF v1, MS-SSIM)', psnr: 'BD-PSNR-YUV', vmaf: 'BD-VMAF v1', ms_ssim: 'BD-MS-SSIM' };
export const METRIC_SHORT = { j: 'J', psnr: 'PSNR-YUV', vmaf: 'VMAF v1', ms_ssim: 'MS-SSIM' };
