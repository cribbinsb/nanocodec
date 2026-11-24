// Shared parts of the BP-3 results pages (tools/bench/pages, assembled by tools/bench/preview.py):
// the statement every page carries (procedure, machine, dataset and clip counts, mode, zero
// line, "internal preview"), view lookup and number formats. Every figure comes from
// data/bp3.json, which is the benchmark reports' own numbers (tools/bench/report.py).
import { METRIC_NAMES, METRIC_SHORT, el, pct } from './common.js';

// The report's metric keys under the site's names.
export const NAMES = { j: METRIC_NAMES.j, psnr_yuv: METRIC_NAMES.psnr, vmaf_v1: METRIC_NAMES.vmaf, ms_ssim: METRIC_NAMES.ms_ssim };
export const SHORT = { j: METRIC_SHORT.j, psnr_yuv: METRIC_SHORT.psnr, vmaf_v1: METRIC_SHORT.vmaf, ms_ssim: METRIC_SHORT.ms_ssim };
export const SETS = { common: 'Common set', own: 'All anchor-valid clips' };
// The zero line's tunes (procedure section 9), by the report's family names.
const ZERO_TUNES = {
  'x264-medium': 'x264 medium, default tune (--tune zerolatency)',
  'x264-medium~psnr': 'x264 medium --tune zerolatency,psnr',
  'x264-medium~ssim': 'x264 medium --tune zerolatency,ssim',
};
export const SPEED_UNIT = 'Mpx/CPU-s';

export const zeroName = (view, metric) => ZERO_TUNES[view.zero_line[metric]] || view.zero_line[metric];
/** The family plotted as a metric's zero line: the zero itself, or the twin it is shown as. */
export const zeroFamily = (view, metric) => view.same_streams[view.zero_line[metric]] || view.zero_line[metric];
export const viewOf = (data, dataset, mode) => data.views.find((v) => v.dataset === dataset && v.rate_mode === mode);
export const viewTitle = (data, view) => `${data.datasets[view.dataset].name}, ${data.modes[view.rate_mode]}`;

/** Megapixels per CPU-second: one decimal below 100, whole numbers above. */
export function speed(value) {
  if (value === null || value === undefined) return '–';
  return value >= 100 ? value.toFixed(0) : value.toFixed(1);
}

/** A BD's 95 % bootstrap interval over clips. */
export function interval(bd) {
  return bd && bd.low !== null && bd.low !== undefined ? `${pct(bd.low)} to ${pct(bd.high)}` : '–';
}

export const mean = (bd) => (bd ? bd.mean : null);

const notRecorded = () => el('strong', { class: 'not-recorded' }, 'not recorded');

/** One build identity: our source commit, its date, version and build type, and each
 * reference encoder's version, from the build record matched by the runs' binary hashes. */
function buildLines(build, views) {
  const own = build.nanocodec;
  return el('div', { class: 'build-identity' },
    el('div', {}, el('strong', {}, 'nanocodec build: '),
      own ? [`source commit ${own.commit}, `, own.date || ['commit date ', notRecorded()], `; ${own.version}; build type: ${own.build}`] : notRecorded(),
      el('span', { class: 'dim' }, ` (${views})`)),
    el('div', {}, el('strong', {}, 'Reference encoders: '), build.references.flatMap((r, i) => [
      i ? '; ' : '', `${r.name} `, r.version ? `${r.version} (${r.commit})` : notRecorded()]),
      '. Each is built with LTO and PGO where its build allows (the Method page lists them).'));
}

/** The builds the results are for, at the top of every page: one block where every view used
 * the same binaries, else one per group of views. */
function buildIdentity(data) {
  const groups = new Map();
  for (const view of data.views) {
    const key = JSON.stringify(view.build);
    groups.set(key, [...(groups.get(key) || []), view]);
  }
  return [...groups.values()].map((views) => buildLines(views[0].build,
    groups.size === 1 ? 'every view' : views.map((v) => viewTitle(data, v)).join('; ')));
}

/** The preview banner, with the reports not there yet. */
export function banner(data) {
  const missing = data.missing.map((m) => `${data.datasets[m.dataset].name} ${data.modes[m.rate_mode]}`);
  const box = document.querySelector('.preview-banner');
  box.replaceChildren(
    el('strong', {}, `${data.preview}.`),
    ` Benchmark procedure ${data.procedure}; every figure is from the procedure's own reports. ${data.procedure_note} `,
    'The runs are at the procedure’s interim phase, which is not a publishable phase. ',
    missing.length ? `No report found for (not shown): ${missing.join('; ')}.` : '',
    ...buildIdentity(data));
}

/** What a view measured, on what, against what: the statement under every chart and table. */
export function statement(data, view) {
  const d = data.datasets[view.dataset];
  const zeros = `BD-J and BD-VMAF v1 against ${zeroName(view, 'j')}, BD-PSNR-YUV against ${zeroName(view, 'psnr_yuv')}, BD-MS-SSIM against ${zeroName(view, 'ms_ssim')}`;
  const quality = view.quality_series === view.timing_series ? ''
    : ` Quality is scored from the ${view.quality_series} series' streams, which the timed streams equal byte for byte.`;
  return `Procedure ${data.procedure}, ${data.modes[view.rate_mode]}, ${d.name}: ${d.about}. `
    + `View: ${view.view_clips} clips where the zero line's curves are well formed; common set: ${view.common_clips} of them, where every family but the +drop rows has well-formed curves; each family's own anchor-valid clip count is in the table. `
    + `Zero line: ${zeros}. Speed: megapixels per CPU-second, geometric mean over clips, on ${view.machine} (series ${view.timing_series}).${quality} `
    + `Phase: ${view.phase_name}. ${data.preview}.`;
}

/** The thin-common-set note of a view that leads with each family's own clips. */
export function thinNote(view) {
  return view.primary_set === 'own'
    ? `The common set here is ${view.common_clips} of ${view.view_clips} clips, so this view opens on each family's own anchor-valid clips: families are then averaged over different clips, and each row states its count. The common-set figures are beside them.`
    : '';
}
