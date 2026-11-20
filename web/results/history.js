// The headline chart's history (history.html): one frame per day, each the last
// integration build of that day re-measured under one protocol (tools/dev/history_chart.py),
// drawn in the overview chart's style with fixed axes, the reference encoders fixed,
// a play / pause button and a day slider. ?frame=N&still=1 shows one frame without
// controls (the GIF and MP4 frames are screenshots of it).
// Data: data/history.json (docs/results/history-2026-11-20/history.json).
import { paretoFront, frontierLine } from './frontier.js';
import { drawScatter } from './chart.js';
import { plotDomain } from './domain.js';
import { CODEC_NAMES, el, fail, fps, loadData, pct, table } from './common.js';

const SHAPES = { nanocodec: 'circle', x264: 'square', x265: 'diamond', 'SVT-AV1': 'triangle', openh264: 'triangle-down', libvpx: 'cross', libaom: 'plus' };
const FRAME_MS = 1100;
const X_LABEL = 'single-thread encode fps, 720p, one AMD EPYC 9R45 (Zen 5) core; ours estimated from instructions (log scale; faster →)';

function referencePoints(data) {
  return Object.entries(data.references).map(([family, r]) => ({
    id: family, x: r.fps_x86, y: r.j, iqr: family === data.zero ? null : r.iqr, kind: 'ref',
    shape: SHAPES[r.owner] || 'circle', label: r.label, flagged: r.flagged, priority: 1,
    aria: `${r.label}: ${pct(r.j)}, ${fps(r.fps_x86)} fps`,
  }));
}

function ourPoints(day) {
  return Object.entries(day.values).filter(([, v]) => v.j !== null && v.fps_x86_estimated).map(([codec, v]) => ({
    id: `nanocodec-${codec}`, x: v.fps_x86_estimated, y: v.j, iqr: v.iqr, kind: 'ours', shape: 'circle',
    label: CODEC_NAMES[codec], flagged: v.flagged, priority: 3,
    aria: `${CODEC_NAMES[codec]} on ${day.date}: ${pct(v.j)}, ${fps(v.fps_x86_estimated)} fps (estimated)`,
  }));
}

/** Each codec's positions up to and including frame `index`, oldest first. */
function trails(data, index) {
  return Object.keys(CODEC_NAMES).map((codec) => data.days.slice(0, index + 1)
    .map((d) => d.values[codec]).filter((v) => v && v.j !== null && v.fps_x86_estimated)
    .map((v) => [v.fps_x86_estimated, v.j]));
}

const AREAS = { rust: 'Rust (crates/)', eval_tools: 'eval and tools', docs: 'docs' };
const count = (n) => n.toLocaleString('en-US');

/** One frame's activity line: commits (by the agent its trailers name), lines added and
 * removed per area, and the Rust lines at the day's build. */
function activityText(day) {
  const a = day.activity;
  if (!a) return '';
  const agents = Object.entries(a.agents).sort((x, y) => y[1] - x[1])
    .map(([name, n]) => `${name === 'unmarked' ? 'no agent trailer' : name} ${count(n)}`).join(', ');
  const lines = Object.entries(AREAS).map(([k, label]) => `+${count(a.lines[k][0])} / −${count(a.lines[k][1])} ${label}`).join(', ');
  const period = a.since === day.date ? day.date : `${a.since} to ${day.date}`;
  return `Git, ${period}: ${count(a.commits)} commits (${agents}); lines ${lines}; ${count(a.rust_lines_total)} lines of Rust at this build.`;
}

function describe(p) {
  return el('div', {}, el('strong', {}, p.label), el('div', {}, p.aria));
}

function draw(root, data, index, domain) {
  const day = data.days[index];
  const points = [...referencePoints(data), ...ourPoints(day)];
  const frontiers = ['ours', 'ref'].map((kind) => {
    const front = paretoFront(points.filter((p) => (kind === 'ours') === (p.kind === 'ours')));
    return { kind, line: frontierLine(front), ids: new Set(front.map((p) => p.id)) };
  });
  root.querySelector('.frame-day').textContent = `${day.date} · build ${day.commit}`;
  root.querySelector('.frame-activity').textContent = activityText(day);
  root.querySelector('.frame-caption').replaceChildren(...(day.caption || []).map((line) => el('li', {}, line)));
  drawScatter(root.querySelector('.chart'), points, {
    xLabel: X_LABEL, yLabel: 'BD-J, % bits for the same quality (lower is fewer bits)', describe, onSelect: () => {},
    frontiers, trails: trails(data, index), domain, ariaLabel: `Bits against speed on ${day.date}`,
  });
}

function dayTable(data) {
  const codecs = Object.keys(CODEC_NAMES);
  return table([
    { label: 'Day', cell: (d) => d.date },
    { label: 'Build', cell: (d) => el('code', {}, d.commit) },
    { label: 'Main changes that day', cell: (d) => (d.caption || []).join(' ') },
    { label: 'Activity', cell: (d) => activityText(d) },
    ...codecs.map((c) => ({ label: `${CODEC_NAMES[c]} J`, num: true, cell: (d) => pct(d.values[c]?.j) })),
    ...codecs.map((c) => ({ label: `${CODEC_NAMES[c]} fps`, num: true, cell: (d) => fps(d.values[c]?.fps_x86_estimated) })),
  ], data.days);
}

function note(data) {
  const s = data.slice;
  return `Each frame is the last commit of that day on the integration branch, built as a plain release build and measured now with one protocol: `
    + `every codec's Default (no --preset), real-time CBR on the chart's ladder (${data.ladder_kbps.join('/')} kbps at 720p30 scaled to each clip, `
    + `plus ${data.low_ladder_kbps.join('/')} kbps on ${data.low_rung_clips.length} clips whose curves need them), ${data.frames} frames, one key frame, `
    + `our reconstruction scored. Bits: BD-J (PSNR-YUV, VMAF v1 and MS-SSIM in equal thirds, class-balanced) against ${data.zero_label} `
    + `on a fixed slice of ${s.clips.length} of the ${data.fresh_clips} held-out fresh clips (${Object.entries(s.per_class).map(([k, n]) => `${n} ${k}`).join(', ')}; `
    + `within a class the first by a hash of the name), averaged over the ${data.clips_used} clips on which every point of every day and every reference overlaps the zero line. `
    + `Speed: our fps are estimated from instructions, scaled to the c8a: callgrind instruction counts of the chart's timing commands (three 720p clips, `
    + `fixed QP found per build for about ${data.timing_rung_kbps} kbps), converted with release ${data.calibration.release}'s measured c8a time per instruction for each codec and clip `
    + `(build ${data.calibration.commit}, its timed PGO build; every day here is a plain release build). The references are the overview chart's, `
    + `their quality re-averaged on the same clips and their fps as timed on the c8a. Our Slow and Fast presets are not shown.`;
}

async function main() {
  const root = document.getElementById('history');
  try {
    const data = await loadData('history');
    const all = [...referencePoints(data), ...data.days.flatMap(ourPoints)];
    const domain = plotDomain(all);
    const params = new URLSearchParams(location.search);
    const still = params.has('still');
    let index = Math.min(Number(params.get('frame') ?? data.days.length - 1), data.days.length - 1);
    root.querySelector('.view-note').textContent = note(data);
    const slider = root.querySelector('input[type=range]');
    const button = root.querySelector('.play');
    slider.max = String(data.days.length - 1);
    slider.value = String(index);
    let timer = null;
    const show = (i) => { index = i; slider.value = String(i); draw(root, data, i, domain); };
    const stop = () => { clearInterval(timer); timer = null; button.textContent = 'Play'; button.setAttribute('aria-pressed', 'false'); };
    button.addEventListener('click', () => {
      if (timer) { stop(); return; }
      if (index === data.days.length - 1) show(0);
      button.textContent = 'Pause';
      button.setAttribute('aria-pressed', 'true');
      timer = setInterval(() => { if (index >= data.days.length - 1) stop(); else show(index + 1); }, FRAME_MS);
    });
    slider.addEventListener('input', () => { stop(); show(Number(slider.value)); });
    if (still) document.body.classList.add('still');
    else root.querySelector('.table-slot').append(dayTable(data));
    show(index);
    window.addEventListener('resize', () => draw(root, data, index, domain));
    document.body.dataset.ready = 'true';
  } catch (error) {
    fail(root, error);
  }
}

main();
