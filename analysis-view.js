// The analysis mode of the comparison page: coding-tool overlays drawn over
// each view and a statistics panel per view, in whichever layout the page
// shows (layout.js; analysis.js reads and draws the decoder's records).
//
// Off by default; the page then looks and decodes as without it (the decode
// workers do not ask their decoders for records). On:
// - each view gets a canvas layer over its picture, redrawn per frame and per
//   zoom change, in picture coordinates so vectors stay crisp at any zoom;
// - zoom and pan are the views' own (view-zoom.js, shared by both views and
//   on without analysis too): the layer draws through the same mapping;
// - hovering a block (or tapping it) shows its record;
// - each view can go fullscreen;
// - the PSNR map (error-map.js) colours each block of a fixed grid by its PSNR
//   against the source the view coded, for one plane at a time, at 16x16 luma
//   blocks or, zoomed in to FINE_GRID_ZOOM and beyond, 8x8 (fixed blocks rather
//   than each codec's partition, so the two views compare block for block); the
//   statistics show the frame's PSNR of each plane and the hover record the block's.
import { ANALYSIS_CODECS, FIELD, PRECISION_NAMES, SHAPE_NAMES, INTRA_CLASS_NAMES, HEAT_LAYERS, LAYERS, LAYER_LABELS, PRED_COLOURS, RunningSummary, describeBlock, shareCategories, differenceSummary, drawOverlay, recordsAt, summarise } from './analysis.js';
import { PLANES, PSNR_SCALE, YUV_WEIGHTS, describeError, errorPixels, formatPsnr, psnrColour, yuvPsnr } from './error-map.js';
import { tickMs } from './timeline.js';

// The statistics text is rewritten at most this often (as panel.js metrics).
const STATS_INTERVAL_MS = 250;
const DEFAULT_LAYERS = ['blocks', 'vectors'];
// The PSNR map shows 8x8 blocks from this shared zoom on (16x16 below it).
const FINE_GRID_ZOOM = 4;
// Colour stops of the PSNR map's scale bar.
const SCALE_STOPS = 5;
// PSNR-YUV's label in the statistics, with its weighting.
const YUV_LABEL = `YUV (${YUV_WEIGHTS.join(':')})`;
const psnrText = psnr => (psnr ? [...PLANES, YUV_LABEL].map(name => `${name} ${formatPsnr(psnr[name])}`).join(' · ') : '—');
/** A PSNR map's frame PSNR of each plane and PSNR-YUV, by name. */
const framePsnr = errors => ({ ...Object.fromEntries(PLANES.map((plane, i) => [plane, errors.frame[i]])), [YUV_LABEL]: yuvPsnr(errors.frame) });
const UNSUPPORTED = 'Analysis is not available for this codec.';
const ORIGINAL = 'The original is uncompressed: it has no coding tools to show.';

// Four characters for every share (0.0% .. 9.9%, 10% .. 100%), so with tabular
// digits (styles.css) a share's width never changes with its value.
const percent = value => `${(100 * value).toFixed(value < 0.1 ? 1 : 0)}%`;
const PRED_ORDER = ['intra', 'inter', 'merge', 'skip'];
/** A category is listed once its mean share reaches this (0.5%), and stays listed: rare ones do not lengthen the line. */
const LISTED_SHARE = 0.005;
/**
 * A share row's two texts, this frame and the mean, over `listed` (a Set of the
 * row's categories, kept by the caller for the session): the `always` ones
 * (analysis.js `shareCategories`) and every one whose mean share has reached
 * LISTED_SHARE, this frame's absent ones at 0.0%. Both cells list the same
 * categories in the same order and every share is four characters, so the two
 * cells and successive frames have the same text widths and wrap alike: a
 * category dropping in or out of one frame no longer reflows the table.
 */
function shareTexts(frame, mean, order, always, listed) {
  for (const key of always) listed.add(key);
  for (const [key, share] of Object.entries(mean ?? {})) if (share >= LISTED_SHARE) listed.add(key);
  const keys = [...listed].sort((a, b) => (order ? order.indexOf(a) - order.indexOf(b) : (parseInt(b) || 0) - (parseInt(a) || 0) || a.localeCompare(b)));
  const text = map => keys.map(key => `${key} ${percent(map?.[key] ?? 0)}`).join(' · ') || '—';
  return [text(frame), text(mean)];
}
/** A running mean of scores: their sum and count only (a session can score for hours). */
class MeanScore {
  constructor() { this.sum = 0; this.count = 0; }
  add(value) { this.sum += value; this.count++; }
  get mean() { return this.sum / this.count; }
}
/** Set an element's text only when it changed (no needless layout or text-selection loss). */
function setText(element, text) { if (element.textContent !== text) element.textContent = text; }
/** The statistics rows: key and label. */
const STATS_ROWS = [
  ['psnr', 'PSNR vs source (dB)'], ['msSsim', 'MS-SSIM (luma, as the evaluation)'], ['tick', 'Source frame compared'],
  ['rendition', 'Source rendition'], ['pred', 'Prediction'], ['cbSize', 'Block size'], ['shape', 'Partition'], ['tbSize', 'Transform'],
  ['coded', 'Coded residual'], ['mvPrecision', 'MV precision'], ['zeroMv', 'Zero MV'], ['intraClass', 'Intra modes'], ['qp', 'QP'],
  ['qpDeltas', 'QP changes (blocks)'], ['bitsPerPixel', 'Bits / pixel'],
];

/** The PSNR map's colour scale as a CSS gradient, low to high, opaque. */
function scaleGradient() {
  const stops = Array.from({ length: SCALE_STOPS }, (_, i) => {
    const [r, g, b] = psnrColour(PSNR_SCALE.low + (PSNR_SCALE.high - PSNR_SCALE.low) * i / (SCALE_STOPS - 1));
    return `rgb(${r} ${g} ${b})`;
  });
  return `linear-gradient(90deg, ${stops.join(', ')})`;
}

/** The page-wide analysis state and controls; one AnalysisView per panel. */
export class AnalysisController {
  /**
   * `toggle`: the Analysis button; `element`: the #analysis section, where its
   * options appear while on; `onEnabled(on)`: tell the decoders. `zoom`: the
   * views' shared zoom (view-zoom.js), which the layers draw through.
   */
  constructor(toggle, element, versions, panels, { onEnabled, zoom }) {
    this.element = element; this.versions = versions; this.onEnabled = onEnabled; this.zoom = zoom;
    this.enabled = false; this.layers = new Set(DEFAULT_LAYERS);
    // The PSNR map's plane: 0 Y, 1 Cb, 2 Cr (error-map.js PLANES).
    this.plane = 0;
    element.innerHTML = `<div class="analysis-bar">
      <div class="segmented analysis-options analysis-layers" role="group" aria-label="Overlay layers">${LAYERS.map(layer =>
        `<button data-layer="${layer}" aria-pressed="false">${LAYER_LABELS[layer]}</button>`).join('')}</div>
      <span class="analysis-hint analysis-options">Hover or tap a block for its record</span>
      <span class="analysis-legend analysis-options">${['intra', 'inter', 'skip', 'merge'].map((name, i) => `<i style="--c:${PRED_COLOURS[i]}"></i>${name}`).join(' ')}</span>
      <div class="analysis-options analysis-psnr" hidden><div class="segmented" role="group" aria-label="PSNR map plane">${PLANES.map((plane, i) =>
        `<button data-plane="${i}" aria-pressed="false">${plane}</button>`).join('')}</div>
        <span class="analysis-psnr-scale">PSNR vs source (dB): ${PSNR_SCALE.low} or less <i style="--scale:${scaleGradient()}"></i> ${PSNR_SCALE.high} or more · <output></output></span></div></div>`;
    this.toggle = toggle;
    this.toggle.addEventListener('click', () => this.setEnabled(!this.enabled));
    for (const button of element.querySelectorAll('[data-layer]')) button.addEventListener('click', () => this.toggleLayer(button.dataset.layer));
    for (const button of element.querySelectorAll('[data-plane]')) button.addEventListener('click', () => { this.plane = +button.dataset.plane; this.showControls(); this.redraw(); });
    this.panels = panels;
    this.views = panels.map(panel => new AnalysisView(panel, this));
    // When both views are analysed: one line comparing them, under the views.
    this.difference = document.createElement('p'); this.difference.className = 'analysis-difference'; this.difference.hidden = true;
    versions.after(this.difference);
    this.showControls();
  }
  setEnabled(on) {
    this.enabled = on;
    this.toggle.setAttribute('aria-pressed', String(on));
    this.element.classList.toggle('active', on);
    for (const view of this.views) view.setEnabled(on);
    this.showControls();
    this.onEnabled(on);
  }
  toggleLayer(layer) {
    if (this.layers.has(layer)) this.layers.delete(layer);
    else {
      if (HEAT_LAYERS.includes(layer)) for (const heat of HEAT_LAYERS) this.layers.delete(heat);
      this.layers.add(layer);
    }
    this.showControls(); this.redraw();
  }
  /** The views' zoom changed: redraw the layers through the new mapping. */
  zoomChanged() { this.showControls(); this.redraw(); }
  /** A tap or click on `panel`'s view (view-zoom.js): pin or unpin its hover record. */
  tapped(panel, event) { this.views[this.panels.indexOf(panel)].tapped(event); }
  /** The analysis state for the debug report (debug-report.js). */
  debugState() {
    return { enabled: this.enabled, layers: [...this.layers], plane: PLANES[this.plane], fineGrid: this.fineGrid };
  }
  /** Whether the PSNR map shows its fine grid (8x8) rather than the coarse one (16x16). */
  get fineGrid() { return this.zoom.state.scale >= FINE_GRID_ZOOM; }
  redraw() { for (const view of this.views) view.place(); }
  /** The difference line, when both views have statistics. */
  showDifference() {
    const means = this.views.map(view => view.state !== 'unsupported' && view.running.mean());
    this.difference.hidden = !this.enabled || !means.every(Boolean);
    if (this.difference.hidden) return;
    const codecs = this.views.map(view => view.panel.current?.codec);
    this.difference.textContent = differenceSummary(means[0], means[1], codecs, this.views.map(view => view.panel.letter));
  }
  showControls() {
    for (const button of this.element.querySelectorAll('[data-layer]')) button.setAttribute('aria-pressed', String(this.layers.has(button.dataset.layer)));
    this.element.querySelector('.analysis-psnr').hidden = !this.layers.has('psnr');
    for (const button of this.element.querySelectorAll('[data-plane]')) button.setAttribute('aria-pressed', String(+button.dataset.plane === this.plane));
    const block = this.fineGrid ? '8×8' : '16×16';
    this.element.querySelector('.analysis-psnr-scale output').textContent = `${PLANES[this.plane]}, ${block} luma blocks (8×8 from ${FINE_GRID_ZOOM}× zoom)`;
  }
}

/** One view's overlay layer, statistics and hover record. */
class AnalysisView {
  constructor(panel, controller) {
    this.panel = panel; this.controller = controller;
    panel.analysis = this;
    this.records = null; this.state = 'off'; this.running = new RunningSummary(); this.summary = null;
    // Each share row's listed categories this session (shareTexts).
    this.listed = {};
    // The latest PSNR map (error-map.js `errorMap`), its image at the drawn grid
    // and plane (made when first drawn), and the mean PSNR of each plane.
    this.errors = null; this.errorImage = null; this.errorImageKey = ''; this.psnr = new RunningSummary();
    // The latest MS-SSIM the metrics worker scored ({ tick, value }) and the scores so far.
    this.msSsim = null; this.msSsimScores = new MeanScore();
    this.drawRequested = false; this.statsShownAt = 0; this.statsTimer = 0; this.hover = null; this.pinned = false;
    this.built = false;
  }
  /** The layer, tip, fullscreen button and statistics, made when analysis is first switched on (the page is unchanged until then). */
  build() {
    if (this.built) return;
    this.built = true;
    const panel = this.panel;
    this.layer = document.createElement('canvas'); this.layer.className = 'analysis-layer';
    this.tip = document.createElement('div'); this.tip.className = 'analysis-tip'; this.tip.hidden = true;
    this.fullscreen = document.createElement('button');
    this.fullscreen.className = 'analysis-fullscreen'; this.fullscreen.textContent = '⛶';
    this.fullscreen.setAttribute('aria-label', `Version ${panel.letter} fullscreen`);
    this.fullscreen.addEventListener('click', () => this.toggleFullscreen());
    // The button's own pointer input is not a pan or a tap on the view (view-zoom.js), as the zoom chip's.
    this.fullscreen.addEventListener('pointerdown', event => event.stopPropagation());
    panel.viewport.append(this.layer, this.tip, this.fullscreen);
    this.stats = document.createElement('div'); this.stats.className = 'analysis-stats';
    panel.viewport.after(this.stats);
    new ResizeObserver(() => this.place()).observe(panel.viewport);
    this.listen();
  }
  get enabled() { return this.controller.enabled; }
  setEnabled(on) {
    if (on) this.build();
    if (!this.built) return;
    for (const element of [this.layer, this.stats, this.fullscreen]) element.hidden = !on;
    this.panel.viewport.classList.toggle('analysing', on);
    if (!on) { this.records = null; this.errors = null; this.hideTip(); }
    this.running.reset(); this.psnr.reset(); this.msSsim = null; this.msSsimScores = new MeanScore(); this.summary = null; this.listed = {}; this.state = on ? 'waiting' : 'off';
    this.place(); this.showStats();
  }
  /** A new comparison started: forget the previous stream's statistics. */
  reset() {
    this.running.reset(); this.psnr.reset(); this.summary = null; this.records = null; this.errors = null; this.msSsim = null; this.msSsimScores = new MeanScore(); this.listed = {};
    this.state = this.enabled ? 'waiting' : 'off';
    if (!this.built) return;
    // The previous stream's record and overlay go too: its blocks are not the new stream's.
    clearTimeout(this.statsTimer); this.statsTimer = 0;
    this.hideTip();
    this.showStats();
  }
  /**
   * A decoded frame was shown for source tick `tick`: its records
   * (`result.analysis`, an ArrayBuffer of packed records) and PSNR map
   * (`result.errorMap`) if any.
   */
  update(result, tick) {
    if (!this.enabled) return;
    this.tick = tick;
    this.state = result.analysisState ?? (ANALYSIS_CODECS.has(this.panel.current?.codec) ? 'waiting' : 'unsupported');
    if (result.analysis) {
      this.records = new Int16Array(result.analysis);
      // Records are in the decoded picture's samples: a smaller spatial layer (or a
      // frame coded smaller) is shown scaled up to the canvas, and so are they.
      this.recordsSize = { width: result.width, height: result.height };
      this.summary = summarise(this.records, this.panel.current?.codec);
      this.running.add(this.summary);
    } else if (!result.repeat) {
      this.records = null;
    }
    if (result.errorMap) {
      this.errors = result.errorMap; this.errorImageKey = '';
      this.psnr.add({ psnr: framePsnr(this.errors) });
    } else if (!result.repeat) {
      this.errors = null;
    }
    this.requestDraw();
    this.scheduleStats();
    // The record under the hovered or pinned point, in this frame's records (offsets
    // into the previous frame's would describe other blocks, or none).
    if (this.hover) {
      if (!this.records) { this.hideTip(); return; }
      this.hover = this.recordsAtPoint(this.hoverPoint);
      if (this.pinned) this.showTip(this.hover);
    }
  }
  /** The metrics worker scored the frame of `tick` (null: too small for five scales). */
  scoredMsSsim(tick, value) {
    if (!this.enabled) return;
    this.msSsim = { tick, value };
    if (value !== null) this.msSsimScores.add(value);
    this.scheduleStats();
  }
  /** Picture size in samples: the canvas holds the picture at the stream's size. */
  pictureSize() { return { width: this.panel.canvas.width, height: this.panel.canvas.height }; }
  /** Picture samples per record sample, across and down (above 1 for a smaller spatial layer, scaled up). */
  recordScale() {
    const picture = this.pictureSize(), records = this.recordsSize ?? picture;
    return { x: picture.width / records.width, y: picture.height / records.height };
  }
  /** The records of the blocks at picture point `point` (recordsAt, in the records' own samples). */
  recordsAtPoint(point) {
    const k = this.recordScale();
    return recordsAt(this.records, point.x / k.x, point.y / k.y);
  }
  /** The picture's mapping onto the viewport at the views' zoom (view-zoom.js). */
  mapping() { return this.controller.zoom.mapping(this.panel); }
  /** The zoom, layout or size changed: redraw the layer. */
  place() {
    if (!this.built) return;
    this.requestDraw();
    const width = this.panel.viewport.clientWidth;
    if (width !== this.placedWidth && this.statsCells) for (const row of this.statsCells.rows) row.style.height = '';
    this.placedWidth = width;
  }
  requestDraw() {
    if (this.drawRequested) return;
    this.drawRequested = true;
    requestAnimationFrame(() => { this.drawRequested = false; this.draw(); });
  }
  draw() {
    if (!this.built) return;
    const context = this.layer.getContext('2d'), map = this.enabled ? this.mapping() : null;
    if (!map) return;
    const ratio = devicePixelRatio, w = Math.round(map.box.width * ratio), h = Math.round(map.box.height * ratio);
    if (this.layer.width !== w || this.layer.height !== h) { this.layer.width = w; this.layer.height = h; }
    context.setTransform(1, 0, 0, 1, 0, 0);
    context.clearRect(0, 0, w, h);
    if (!this.records) return;
    const scale = map.s * ratio;
    context.setTransform(scale, 0, 0, scale, map.ox * ratio, map.oy * ratio);
    this.drawErrors(context);
    // The records through their own scale onto the picture (recordScale).
    const k = this.recordScale(), recordsScale = scale * Math.min(k.x, k.y);
    context.setTransform(scale * k.x, 0, 0, scale * k.y, map.ox * ratio, map.oy * ratio);
    const clip = { x: -map.ox / map.s / k.x, y: -map.oy / map.s / k.y, width: map.box.width / map.s / k.x, height: map.box.height / map.s / k.y };
    drawOverlay(context, this.records, { codec: this.panel.current?.codec, layers: this.controller.layers, scale: recordsScale, clip });
    if (this.hover) this.outline(context, this.hover, recordsScale);
  }
  /**
   * The PSNR map under the outlines, when its layer is on: one image pixel per
   * block, scaled unsmoothed onto the blocks (in picture coordinates, through
   * the context's transform) and clipped to the picture, as edge blocks overhang it.
   */
  drawErrors(context) {
    if (!this.errors || !this.controller.layers.has('psnr')) return;
    const { fineGrid: fine, plane } = this.controller, key = `${fine}:${plane}`;
    if (this.errorImageKey !== key) {
      const { rgba, columns, rows } = errorPixels(this.errors, fine, plane);
      this.errorImage ??= document.createElement('canvas');
      this.errorImage.width = columns; this.errorImage.height = rows;
      this.errorImage.getContext('2d').putImageData(new ImageData(rgba, columns, rows), 0, 0);
      this.errorImageKey = key;
    }
    // The map is at its source's size, which a smaller spatial layer is scaled to (decode-worker.js).
    const picture = this.pictureSize(), grid = fine ? this.errors.fine : this.errors.coarse;
    const sx = picture.width / this.errors.width, sy = picture.height / this.errors.height;
    context.save();
    context.beginPath(); context.rect(0, 0, picture.width, picture.height); context.clip();
    context.imageSmoothingEnabled = false;
    context.drawImage(this.errorImage, 0, 0, grid.columns * grid.block * sx, grid.rows * grid.block * sy);
    context.restore();
  }
  outline(context, found, scale) {
    const r = found.coding;
    if (r < 0) return;
    context.save();
    context.lineWidth = 2 / scale; context.strokeStyle = '#fff';
    const f = field => this.records[r + FIELD[field]];
    context.strokeRect(f('x'), f('y'), f('w'), f('h'));
    context.restore();
  }
  /** Picture coordinates of a pointer event, or null outside the picture. */
  pictureAt(event) {
    const map = this.mapping();
    if (!map) return null;
    const x = (event.clientX - map.box.left - map.ox) / map.s, y = (event.clientY - map.box.top - map.oy) / map.s;
    return x >= 0 && y >= 0 && x < map.width && y < map.height ? { x, y, map } : null;
  }
  /** Hovering a block shows its record; a tap (view-zoom.js) pins it (`tapped`). */
  listen() {
    const area = this.panel.viewport;
    area.addEventListener('pointermove', event => {
      if (this.enabled && !this.pinned && event.buttons === 0) this.hoverAt(event);
    });
    area.addEventListener('pointerleave', () => { if (!this.pinned) this.hideTip(); });
  }
  /** A tap or click: a mouse click toggles the pinned record, a touch tap always pins one. */
  tapped(event) {
    if (!this.enabled) return;
    this.pinned = !this.pinned || event.pointerType !== 'mouse';
    this.hoverAt(event);
  }
  hoverAt(event) {
    const at = this.records && this.pictureAt(event);
    if (!at) { this.hideTip(); return; }
    this.hoverPoint = { x: at.x, y: at.y };
    this.hover = this.recordsAtPoint(this.hoverPoint);
    this.tipAt = { x: event.clientX - at.map.box.left, y: event.clientY - at.map.box.top };
    this.showTip(this.hover);
    this.requestDraw();
  }
  showTip(found) {
    const lines = describeBlock(this.records, found, this.panel.current?.codec);
    const error = this.errors && describeError(this.errors, this.hoverPoint.x, this.hoverPoint.y, this.controller.fineGrid, this.pictureSize());
    if (error) lines.push(error);
    if (!lines.length) { this.hideTip(); return; }
    this.tip.textContent = lines.join('\n');
    this.tip.hidden = false;
    const box = this.panel.viewport.getBoundingClientRect();
    const left = Math.min(this.tipAt.x + 12, box.width - this.tip.offsetWidth - 4), top = Math.min(this.tipAt.y + 12, box.height - this.tip.offsetHeight - 4);
    Object.assign(this.tip.style, { left: `${Math.max(4, left)}px`, top: `${Math.max(4, top)}px` });
  }
  hideTip() { this.tip.hidden = true; this.hover = null; this.pinned = false; this.requestDraw(); }
  toggleFullscreen() {
    if (document.fullscreenElement === this.panel.viewport) document.exitFullscreen();
    else this.panel.viewport.requestFullscreen?.();
  }
  scheduleStats() {
    if (this.statsTimer) return;
    const wait = this.statsShownAt + STATS_INTERVAL_MS - performance.now();
    if (wait <= 0) this.showStats();
    else this.statsTimer = setTimeout(() => { this.statsTimer = 0; this.showStats(); }, wait);
  }
  showStats() {
    this.statsShownAt = performance.now();
    this.controller.showDifference();
    if (!this.enabled) { this.statsMessage(''); return; }
    if (this.state === 'unsupported') { this.statsMessage(this.panel.current?.source === 'original' ? ORIGINAL : UNSUPPORTED); return; }
    const now = this.summary, mean = this.running.mean(), psnrMean = this.psnr.mean();
    if (!now) { this.statsMessage('Analysis: loading the analysis decoder…'); return; }
    const cells = this.statsCells ??= this.buildStatsTable();
    const qp = s => s?.qp == null ? '—' : `${s.qp.toFixed(1)}${s.qpRange ? ` [${s.qpRange[0]}–${s.qpRange[1]}]` : ''}`;
    const always = shareCategories(this.panel.current?.codec);
    const shares = (key, order) => shareTexts(now[key], mean[key], order, always[key] ?? [], this.listed[key] ??= new Set());
    const values = {
      psnr: [psnrText(this.errors && framePsnr(this.errors)), psnrText(psnrMean?.psnr)],
      msSsim: [this.msSsim ? `${this.msSsim.value === null ? 'too small' : this.msSsim.value.toFixed(5)} · tick ${this.msSsim.tick}` : '—',
        this.msSsimScores.count ? `${this.msSsimScores.mean.toFixed(5)} over ${this.msSsimScores.count} scored` : '—'],
      tick: [Number.isFinite(this.tick) ? `tick ${this.tick} · ${(tickMs(this.tick) / 1000).toFixed(3)} s` : '—', ''],
      rendition: [this.panel.current?.rendition ?? 'not a sample clip', ''],
      pred: shares('pred', PRED_ORDER), cbSize: shares('cbSize'), shape: shares('shape', SHAPE_NAMES), tbSize: shares('tbSize'),
      coded: [percent(now.coded), percent(mean.coded ?? 0)],
      mvPrecision: shares('mvPrecision', PRECISION_NAMES),
      zeroMv: [now.zeroMv == null ? '—' : percent(now.zeroMv), mean.zeroMv == null ? '—' : percent(mean.zeroMv)],
      intraClass: shares('intraClass', INTRA_CLASS_NAMES),
      qp: [qp(now), mean.qp == null ? '—' : mean.qp.toFixed(1)],
      qpDeltas: [String(now.qpDeltas), mean.qpDeltas?.toFixed(0) ?? '—'],
      bitsPerPixel: [now.bitsPerPixel.toFixed(3), (mean.bitsPerPixel ?? 0).toFixed(3)],
    };
    cells.psnrLabel.textContent = `PSNR vs source (dB) · ${this.errors ? `${this.errors.width}×${this.errors.height}` : '—'}`;
    cells.meanLabel.textContent = `Mean of ${this.running.frames}`;
    for (const [key, texts] of Object.entries(values)) texts.forEach((text, i) => setText(cells[key][i], text));
    this.holdRowHeights(cells.rows);
  }
  /**
   * Rows never shrink while the view keeps its width: a line that wraps for one
   * frame's numbers and not the next's would otherwise move everything below.
   * A resize (`place`) lets them fit again.
   */
  holdRowHeights(rows) {
    for (const row of rows) {
      const height = row.getBoundingClientRect().height;
      if (height > (parseFloat(row.style.height) || 0)) row.style.height = `${height}px`;
    }
  }
  /** The statistics as one line of text instead of the table (off, unsupported, loading). */
  statsMessage(text) {
    if (this.statsCells || this.stats.textContent !== text) this.stats.textContent = text;
    this.statsCells = null;
  }
  /**
   * The statistics table, made once per view and then only its cells' text
   * changes (no innerHTML rebuild every STATS_INTERVAL_MS): its columns have
   * fixed widths (styles.css), so the numbers never move the layout.
   */
  buildStatsTable() {
    this.stats.innerHTML = `<p class="analysis-note">Analysis on: decode timing is not representative (the decoder records every block).</p><table><colgroup><col class="stats-label"><col><col></colgroup><thead><tr><th>By area</th><td>This frame</td><td class="mean-label"></td></tr></thead><tbody>${
      STATS_ROWS.map(([key, label]) => `<tr data-row="${key}"><th>${label}</th><td></td><td></td></tr>`).join('')}</tbody></table><p class="analysis-note">PSNR: per plane against the source frame this view coded, at its own size, on the source timeline's tick shown (30 ticks a second; views showing the same tick were scored against the same instant); PSNR-YUV weights the planes ${YUV_WEIGHTS.join(':')}, as the PSNR-YUV above. MS-SSIM (~0.1 s a 720p frame) is scored in its own worker on the newest frame at most once a second, so not every frame; a paused frame is always scored.</p>`;
    const cells = Object.fromEntries(STATS_ROWS.map(([key]) => [key, [...this.stats.querySelectorAll(`[data-row="${key}"] td`)]]));
    return { ...cells, rows: [...this.stats.querySelectorAll('tr')], psnrLabel: this.stats.querySelector('[data-row="psnr"] th'), meanLabel: this.stats.querySelector('.mean-label') };
  }
}
