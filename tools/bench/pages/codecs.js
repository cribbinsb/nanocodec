// Results by codec (codecs.html): for each format, our presets and the reference encoders of
// that format in every reported view (dataset and rate mode), on both clip sets, for the
// chosen metric. Data: data/bp3.json (tools/bench/preview.py).
import { CODEC_NAMES, control, el, fail, loadData, pct, segmented, table } from './common.js';
import { NAMES, SHORT, SPEED_UNIT, banner, mean, speed, statement, viewTitle } from './bp3.js';

const COMMON_HEADLINE = 'common set';
const state = { metric: 'j' };

/** A family's figures in a view; a twin the report measured identically has its kept row's. */
const valuesOf = (view, family) => view.values[view.same_streams[family] || family];

/** "BD (clips)" of a family on one clip set of a view, or a dash where it has none. */
function cell(view, family, set) {
  const v = valuesOf(view, family);
  if (!v || (set === 'common' && v.headline_set !== COMMON_HEADLINE)) return '–';
  const value = mean(v[set][state.metric]);
  return value === null ? '–' : `${pct(value)} (${set === 'common' ? v.clips : v.own_clips})`;
}

function render(data, root) {
  const speedOf = (f) => data.views.map((v) => v.values[f]?.speed).find(Boolean) ?? 0;
  const out = data.codec_order.map((codec) => {
    const families = Object.keys(data.points).filter((f) => data.points[f].codec === codec)
      .sort((a, b) => (data.points[b].ours - data.points[a].ours) || speedOf(a) - speedOf(b));
    if (!families.length) return null;
    return el('section', {},
      el('h2', { id: codec }, CODEC_NAMES[codec]),
      table([
        { label: 'Encoder', cell: (f) => [el('span', { class: `swatch ${data.points[f].ours ? 'ours' : 'ref'}` }), data.points[f].label] },
        ...data.views.flatMap((view) => [
          { label: `${viewTitle(data, view)}: common set (clips)`, num: true, cell: (f) => cell(view, f, 'common') },
          { label: 'all anchor-valid (clips)', num: true, cell: (f) => cell(view, f, 'own') },
          { label: SPEED_UNIT, num: true, cell: (f) => speed(valuesOf(view, f)?.speed) },
        ]),
      ], families, (f) => (data.points[f].ours ? 'ours' : '')));
  });
  root.querySelector('.codec-tables').replaceChildren(
    el('p', { class: 'note' }, `${NAMES[state.metric]}; in brackets, the clips averaged. Each view has two BD columns, the common set (every family over the same clips) and each family's own anchor-valid clips, then its speed. A +drop row has only its own clips. A tune twin that a report measured identically to another row (the overview lists them) shows that row's figures. ${data.preview}.`),
    ...out.filter(Boolean),
    ...data.views.map((view) => el('p', { class: 'note measured' }, el('strong', {}, `${viewTitle(data, view)}. `), statement(data, view))));
}

async function main() {
  const root = document.getElementById('codecs');
  try {
    const data = await loadData('bp3');
    banner(data);
    root.querySelector('.controls').append(control('Metric', segmented('Metric',
      data.metrics.map((m) => ({ value: m, label: SHORT[m] })), state.metric, (v) => { state.metric = v; render(data, root); })));
    render(data, root);
  } catch (error) {
    fail(root, error);
  }
}

main();
