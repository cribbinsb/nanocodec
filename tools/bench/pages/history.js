// History (history.html): our presets and their Pareto frontier, one frame per day's build,
// each re-measured under the benchmark procedure on the history clip subset, with the
// reference encoders as fixed points; CBR and Fixed QP separately. The form is the earlier
// history page's (web/results/history.js): fixed axes, earlier frames' frontiers fading,
// play / pause and a day slider. Data: data/bp3-history.json (tools/bench/preview_history.py).
import { paretoFront, frontierLine } from './frontier.js';
import { drawScatter } from './chart.js';
import { plotDomain } from './domain.js';
import { CODEC_NAMES, control, el, fail, loadData, pct, segmented, table } from './common.js';
import { SPEED_UNIT, speed } from './bp3.js';

const SHAPES = {
  nanocodec: 'circle', x264: 'square', x265: 'diamond', 'SVT-AV1': 'triangle', openh264: 'triangle-down',
  libvpx: 'cross', libaom: 'plus', Kvazaar: 'pentagon', VVenC: 'hexagon',
};
const FRAME_MS = 700;
const GHOST_OPACITY = 0.7;
const GHOST_FADE = 0.6;
const ALL = 'all';
const state = { mode: 'cbr', codec: ALL, index: 0, timer: null };

const viewOf = (frame) => frame.views[state.mode];
/** The frames that have the chosen rate mode, in order. */
const framesOf = (data) => data.frames.filter((f) => viewOf(f));
const inCodec = (key) => state.codec === ALL || key.split('@')[0] === state.codec;
const presetLabel = (key) => {
  const [codec, preset] = key.split('@');
  return `${CODEC_NAMES[codec]} ${preset[0].toUpperCase()}${preset.slice(1)}`;
};

/** Our points of a frame in the current view, as {key, x, y}. */
function ours(frame) {
  return Object.entries(viewOf(frame).values).filter(([k, v]) => inCodec(k) && v.j !== null && v.speed)
    .map(([key, v]) => ({ key, x: v.speed, y: v.j, v }));
}

const frontOf = (frame) => paretoFront(ours(frame));

function ourPoints(frame, all) {
  const front = new Set(frontOf(frame).map((p) => p.key));
  return ours(frame).filter((p) => all || front.has(p.key)).map((p) => ({
    id: `nanocodec-${p.key}`, x: p.x, y: p.y, iqr: front.has(p.key) && p.v.low !== null ? [p.v.low, p.v.high] : null,
    kind: 'ours', shape: 'circle', label: front.has(p.key) ? presetLabel(p.key) : '', priority: front.has(p.key) ? 3 : 2,
    classes: front.has(p.key) ? '' : 'off-front', scale: front.has(p.key) ? 0.8 : 0.6,
    aria: `${presetLabel(p.key)}, ${frame.label}: ${pct(p.y)}, ${speed(p.x)} ${SPEED_UNIT}`,
  }));
}

function referencePoints(data) {
  const refs = data.references[state.mode];
  return Object.entries(refs?.values || {}).filter(([, r]) => r.j !== null && r.speed).map(([family, r]) => ({
    id: family, x: r.speed, y: r.j, iqr: null, kind: 'ref', shape: SHAPES[r.owner] || 'circle', label: r.label, priority: 1,
    aria: `${r.label}: ${pct(r.j)} on its ${r.clips} anchor-valid history clips, ${speed(r.speed)} ${SPEED_UNIT} (measured once, benchmark of 2026-11-24)`,
  }));
}

function ghosts(frames, index) {
  return frames.slice(0, index).map((f, i) => ({
    line: frontierLine(frontOf(f)), cls: 'ghost-front', opacity: (GHOST_OPACITY * GHOST_FADE ** (index - 1 - i)).toFixed(3),
  }));
}

function ladders(frame) {
  return Object.keys(CODEC_NAMES).filter((c) => state.codec === ALL || c === state.codec)
    .map((codec) => ({ cls: 'ladder', line: ours(frame).filter((p) => p.key.split('@')[0] === codec).sort((a, b) => a.x - b.x).map((p) => [p.x, p.y]) }));
}

const rungsText = (frame) => Object.entries(frame.rungs).map(([codec, rungs]) => `${CODEC_NAMES[codec]} (${rungs.join(', ')})`).join('; ');
const notRecorded = () => el('strong', { class: 'not-recorded' }, 'not recorded');
const complianceText = (view) => (view?.compliance?.length ? view.compliance.map((c) => `${c.label} ${c.value}`).join('; ') : null);

function fillHead(root, data, frame) {
  const view = viewOf(frame);
  root.querySelector('.frame-day').replaceChildren(
    `${frame.label} · build `, frame.commit ? el('code', {}, frame.commit) : notRecorded(), frame.commit_date ? ` (${frame.commit_date})` : '',
    ` · ${data.modes[state.mode]} · ${view.clips} of the ${data.subset.clips} history clips`);
  root.querySelector('.frame-presets').textContent = `Codecs and presets in this build: ${rungsText(frame)}.`;
  const compliance = complianceText(view);
  root.querySelector('.frame-compliance').replaceChildren(...(state.mode !== 'cbr' ? ['Fixed QP: no rate control, so no compliance figures.']
    : ['Measured compliance, this build: ', compliance || notRecorded(), '.']));
  root.querySelector('.frame-caption').replaceChildren(...(frame.caption || []).map((line) => el('li', {}, line)));
  const adapted = Object.entries(frame.adaptations || {});
  root.querySelector('.frame-adapted').textContent = adapted.length
    ? `Commands adapted to this build: ${adapted.map(([what, jobs]) => `${what} (${jobs} jobs)`).join('; ')}.` : '';
  if (view.encoder_failures) root.querySelector('.frame-adapted').textContent += ` ${view.encoder_failures} points are encoder failures in this build (counted in its report, absent from the curves).`;
  if (frame.note) root.querySelector('.frame-adapted').textContent += ` ${frame.note}`;
}

/** Reserve the tallest frame's text height above the chart, over every frame of both rate
 * modes at the current width, so the chart never moves between frames or modes. */
function fixHeadHeight(root, data) {
  const head = root.querySelector('.frame-head');
  const mode = state.mode;
  head.style.minHeight = '';
  let tallest = 0;
  for (state.mode of Object.keys(data.modes)) {
    for (const frame of framesOf(data)) {
      fillHead(root, data, frame);
      tallest = Math.max(tallest, head.getBoundingClientRect().height);
    }
  }
  state.mode = mode;
  head.style.minHeight = `${Math.ceil(tallest)}px`;
}

function draw(root, data, domain) {
  const frames = framesOf(data);
  const frame = frames[state.index];
  const all = root.querySelector('.all-toggle').checked;
  const points = [...referencePoints(data), ...ourPoints(frame, all)];
  const refs = paretoFront(points.filter((p) => p.kind !== 'ours'));
  const front = frontOf(frame);
  fillHead(root, data, frame);
  root.querySelector('.day-label').textContent = `${frame.label} · frame ${state.index + 1} of ${frames.length}`;
  drawScatter(root.querySelector('.chart'), points, {
    xLabel: `encode speed, ${SPEED_UNIT}, one core of ${data.machine_name} (log scale; faster →)`,
    yLabel: 'BD-J, % bits for the same quality (lower is fewer bits)',
    describe: (p) => el('div', {}, el('strong', {}, p.label || p.id), el('div', {}, p.aria)), onSelect: () => {},
    frontiers: [
      { kind: 'ref', line: frontierLine(refs), ids: new Set(refs.map((p) => p.id)) },
      { kind: 'ours bold', line: frontierLine(front), ids: new Set(front.map((p) => `nanocodec-${p.key}`)) },
    ],
    lines: [...ghosts(frames, state.index), ...(all ? ladders(frame) : [])], domain,
    ariaLabel: `Bits against speed, ${frame.label}`,
  });
}

/** Fixed axes over every frame of the mode, so the chart does not move between frames. */
function domainOf(data) {
  const points = [...referencePoints(data), ...framesOf(data).flatMap((f) => { const c = state.codec; state.codec = ALL; const p = ourPoints(f, true); state.codec = c; return p; })];
  return points.length ? plotDomain(points) : null;
}

function dayTable(data) {
  const cell = (frame, mode) => {
    const view = frame.views[mode];
    if (!view) return data.absent[`${frame.id}/${mode}`] || 'not measured';
    const save = state.mode; state.mode = mode;
    const text = frontOf(frame).map((p) => `${presetLabel(p.key)} ${pct(p.y)} at ${speed(p.x)}`).join('; ');
    state.mode = save;
    return text;
  };
  return table([
    { label: 'Frame', cell: (f) => f.label },
    { label: 'Build', cell: (f) => (f.commit ? el('code', {}, f.commit) : notRecorded()) },
    { label: 'Codecs and presets', cell: (f) => rungsText(f) },
    { label: `CBR front, slowest first (BD-J at ${SPEED_UNIT})`, cell: (f) => cell(f, 'cbr') },
    { label: 'Fixed QP front', cell: (f) => cell(f, 'qp') },
    { label: 'CBR compliance', cell: (f) => complianceText(f.views.cbr) || (f.views.cbr ? notRecorded() : '–') },
    { label: 'Main changes since the previous frame', cell: (f) => (f.caption || []).join('; ') },
  ], data.frames);
}

/** The fixed reference points, both modes: BD-J, the clips it rests on, speed. */
function referenceTable(data) {
  const modes = Object.keys(data.modes).filter((m) => data.references[m]);
  const families = [...new Set(modes.flatMap((m) => Object.keys(data.references[m].values)))];
  const of = (f, m) => data.references[m]?.values[f];
  return el('div', {},
    el('h3', {}, 'References: measured once on the history clips, benchmark of 2026-11-24'),
    el('p', { class: 'note' }, modes.map((m) => `${data.modes[m]}: ${data.references[m].view_clips} of the ${data.subset.clips} history clips have a well-formed zero line; every reference has well-formed curves on ${data.references[m].common_clips} of them.`).join(' ') + ' Each row is over that reference’s own anchor-valid clips (in brackets).'),
    table([
      { label: 'Reference', cell: (f) => (of(f, modes[0]) || of(f, modes[1])).label },
      ...modes.flatMap((m) => [
        { label: `${data.modes[m]}: BD-J (clips)`, num: true, cell: (f) => (of(f, m) && of(f, m).j !== null ? `${pct(of(f, m).j)} (${of(f, m).clips})` : '–') },
        { label: SPEED_UNIT, num: true, cell: (f) => speed(of(f, m)?.speed) },
      ]),
    ], families));
}

function setTicks(root, frames) {
  const n = frames.length;
  root.querySelector('.day-ticks').replaceChildren(...frames.map((f, i) => el('span', {
    style: `left: ${n > 1 ? (i / (n - 1)) * 100 : 0}%`, class: i === 0 || i === n - 1 || i % 3 === 0 ? '' : 'thinned',
  }, f.tick)));
}

async function main() {
  const root = document.getElementById('history');
  try {
    const data = await loadData('bp3-history');
    document.querySelector('.preview-banner').append(` Benchmark procedure ${data.procedure}. ${data.status}`);
    document.querySelector('.history-notes').replaceChildren(...data.notes.map((n) => el('li', {}, n)));
    if (!data.frames.length) {
      root.replaceChildren(el('p', { class: 'disclaimer' }, 'No day has a finished report yet; this page fills in as they arrive.'));
      return;
    }
    if (!framesOf(data).length) state.mode = 'qp';
    const slider = root.querySelector('input[type=range]');
    const button = root.querySelector('.play');
    let domain = domainOf(data);
    const reset = (index) => {
      const frames = framesOf(data);
      state.index = Math.min(index ?? frames.length - 1, frames.length - 1);
      slider.max = String(frames.length - 1);
      slider.value = String(state.index);
      setTicks(root, frames);
      domain = domainOf(data);
      draw(root, data, domain);
    };
    const show = (i) => { state.index = i; slider.value = String(i); draw(root, data, domain); };
    const stop = () => { clearInterval(state.timer); state.timer = null; button.textContent = 'Play'; button.setAttribute('aria-pressed', 'false'); };
    const play = () => {
      button.textContent = 'Pause'; button.setAttribute('aria-pressed', 'true');
      state.timer = setInterval(() => show(state.index >= framesOf(data).length - 1 ? 0 : state.index + 1), FRAME_MS);
    };
    button.addEventListener('click', () => (state.timer ? stop() : play()));
    slider.addEventListener('input', () => { stop(); show(Number(slider.value)); });
    root.querySelector('.all-toggle').addEventListener('change', () => draw(root, data, domain));
    root.querySelector('.controls').prepend(
      control('Rate mode', segmented('Rate mode', Object.entries(data.modes).map(([value, label]) => ({
        value, label, disabled: !data.frames.some((f) => f.views[value]),
      })), state.mode, (v) => { stop(); state.mode = v; reset(); })),
      control('Front of', segmented('Front of', [{ value: ALL, label: 'All' }, ...Object.entries(CODEC_NAMES).map(([value, label]) => ({ value, label }))],
        state.codec, (v) => { state.codec = v; draw(root, data, domain); })));
    root.querySelector('.table-slot').append(dayTable(data), referenceTable(data));
    fixHeadHeight(root, data);
    const params = new URLSearchParams(location.search);
    if (params.get('mode') in data.modes && data.frames.some((f) => f.views[params.get('mode')])) state.mode = params.get('mode');
    reset(params.has('frame') ? Number(params.get('frame')) : undefined);
    if (!params.has('frame')) play();
    window.addEventListener('resize', () => { fixHeadHeight(root, data); draw(root, data, domain); });
    document.body.dataset.ready = 'true';
  } catch (error) {
    fail(root, error);
  }
}

main();
