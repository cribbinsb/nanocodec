// Rate compliance (compliance.html): for each CBR view, every encoder's figures from the one
// external bucket replay (procedure section 8), and the exclusion check of each family that
// lost clips (section 9). Data: data/bp3.json (tools/bench/preview.py).
import { el, fail, loadData, pct, table } from './common.js';
import { banner, statement, viewTitle } from './bp3.js';

const share = (value) => `${(100 * value).toFixed(2)}%`;
const ratio = (value) => (value === null || value === undefined ? '–' : value.toFixed(3));

function section(data, view) {
  const rows = Object.entries(view.values).filter(([, v]) => v.compliance)
    .map(([family, v]) => ({ family, v, c: v.compliance, x: v.exclusion_check, p: data.points[family] }))
    .sort((a, b) => (b.p.ours - a.p.ours) || a.p.label.localeCompare(b.p.label));
  const cls = (r) => (r.p.ours ? 'ours' : '');
  const name = { label: 'Encoder', cell: (r) => [el('span', { class: `swatch ${r.p.ours ? 'ours' : 'ref'}` }), r.p.label] };
  return el('section', {},
    el('h2', { id: view.id }, viewTitle(data, view)),
    el('p', { class: 'note measured' }, statement(data, view)),
    table([
      name,
      { label: 'Points', num: true, cell: (r) => String(r.c.points) },
      { label: 'Frames', num: true, cell: (r) => String(r.c.frames) },
      { label: 'Frames over the bucket', num: true, cell: (r) => share(r.c.share_frames_over) },
      { label: 'Points with a frame over it', num: true, cell: (r) => share(r.c.share_points_over) },
      { label: 'Worst excess (buffers)', num: true, cell: (r) => r.c.worst_excess_buffers.toFixed(2) },
      { label: '95th-percentile peak (buffers)', num: true, cell: (r) => r.c.p95_peak_buffers.toFixed(2) },
      { label: 'Rate over target', num: true, cell: (r) => ratio(r.c.mean_rate_over_target) },
    ], rows, cls),
    el('h3', {}, 'Exclusion check: the families that lost clips'),
    el('p', { class: 'note' }, 'For each family with a malformed curve on some clip: its rate over target on the lost and on the kept clips, and our BD-J on those clips (as the report prints it).'),
    table([
      name,
      { label: 'Lost clips', num: true, cell: (r) => String(r.x.missing_clips) },
      { label: 'Rate over target, lost', num: true, cell: (r) => ratio(r.x.rate_over_target_missing) },
      { label: 'Rate over target, kept', num: true, cell: (r) => ratio(r.x.rate_over_target_kept) },
      { label: 'Our BD-J on the lost clips', num: true, cell: (r) => pct(r.x.ours_bd_j_on_missing, 2) },
      { label: 'Our BD-J on the kept clips', num: true, cell: (r) => pct(r.x.ours_bd_j_on_kept, 2) },
    ], rows.filter((r) => r.x && r.x.missing_clips), cls));
}

async function main() {
  const root = document.getElementById('compliance');
  try {
    const data = await loadData('bp3');
    banner(data);
    root.replaceChildren(...data.views.filter((v) => v.rate_mode === 'cbr').map((v) => section(data, v)));
  } catch (error) {
    fail(root, error);
  }
}

main();
