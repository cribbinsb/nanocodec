// Coding-tool analysis of decoded pictures: reading the decoder's packed block
// records, summarising them and drawing them over the picture.
//
// With analysis on, the decode worker passes, with each shown frame, the
// decoder's block records (nc-common `stream_stats`: one record per coding,
// prediction, transform and loop-filter block, packed by `pack_records` into
// HALFWORDS signed 16-bit values each, in the FIELD order below; nc-web
// `BrowserDecoder.analysis_frame`). Everything here works on that flat
// Int16Array: no per-block objects, so a 720p frame's few thousand records
// cost one pass to summarise and one to draw.
//
// Drawing is in picture coordinates through the context's transform (the
// caller maps picture to screen pixels, zoom and pan included), with line
// widths divided by the scale so outlines stay one screen pixel at any zoom.

/** Codecs whose decoders fill the records (others show a notice). */
export const ANALYSIS_CODECS = new Set(['h264', 'hevc', 'av1', 'vp9', 'vvc', 'av2']);
/** Values per record and their order (nc-common `pack_records`). */
export const HALFWORDS = 24;
export const FIELD = {
  kind: 0, pred: 1, shape: 2, depth: 3, x: 4, y: 5, w: 6, h: 7, mode: 8, mode2: 9, cls: 10, flags: 11,
  qp: 12, qpDelta: 13, ref0: 14, ref1: 15, mv0x: 16, mv0y: 17, mv1x: 18, mv1y: 19, mvd0x: 20, mvd0y: 21,
  nonzero: 22, bits: 23,
};
export const KIND = { coding: 0, prediction: 1, transform: 2, filter: 3 };
export const PRED = { intra: 0, inter: 1, skip: 2, merge: 3 };
const PRED_NAMES = ['intra', 'inter', 'skip', 'merge'];
export const SHAPE_NAMES = ['2Nx2N', '2NxN', 'Nx2N', 'NxN', '2NxnU', '2NxnD', 'nLx2N', 'nRx2N', '4x4 (16)', 'PCM'];
const H264_INTRA_4X4 = SHAPE_NAMES[8];
const INTRA_CLASS = { planar: 0, dc: 1, angular: 2 };
/** The intra class names by `cls` (the statistics' and the hover record's). */
export const INTRA_CLASS_NAMES = ['planar', 'DC', 'angular', 'other'];
const FLAG = { codedY: 1, codedCb: 2, codedCr: 4, transformSkip: 8, qpDeltaCoded: 16, bi: 32 };
/** Each codec's record conventions: motion vector units per luma sample, and
 * the QP heat map's range and scale (H.264 / HEVC / VVC QP; AV1 / VP9 / AV2
 * qindex, 0..255). */
const CODEC_UNITS = {
  h264: { mv: 4, qp: { low: 15, high: 51, scale: 'qp' } },
  hevc: { mv: 4, qp: { low: 15, high: 51, scale: 'qp' } },
  av1: { mv: 8, qp: { low: 40, high: 255, scale: 'qindex' } },
  vp9: { mv: 8, qp: { low: 40, high: 255, scale: 'qindex' } },
  vvc: { mv: 16, qp: { low: 15, high: 63, scale: 'qp' } },
  av2: { mv: 8, qp: { low: 40, high: 255, scale: 'qindex' } },
};
const units = codec => CODEC_UNITS[codec] ?? CODEC_UNITS.hevc;
/** The overlay layers a viewer can switch on. */
export const LAYERS = ['blocks', 'transforms', 'vectors', 'intra', 'qp', 'bits', 'psnr'];
export const LAYER_LABELS = { blocks: 'Blocks', transforms: 'Transforms', vectors: 'Motion vectors', intra: 'Intra modes', qp: 'QP map', bits: 'Bits map', psnr: 'PSNR map' };
/** The heat maps share the fill under the outlines: one at a time. The PSNR map
 * (error-map.js) is drawn by analysis-view.js from the decoder's error sums, not the records. */
export const HEAT_LAYERS = ['qp', 'bits', 'psnr'];
export const PRED_COLOURS = ['#ff5a36', '#3b8bff', '#a8b3ad', '#27c27a'];
// Heat maps use fixed scales so two views compare directly.
const BITS_PER_PIXEL_SCALE = { low: Math.log2(1 / 64), high: Math.log2(4) };
const HEAT_ALPHA = 0.5;
// How strongly the block layer marks each prediction type (indexed by PRED):
// the fill and outline opacity. The common inter types (inter, skip, merge)
// cover most of a P frame, so they are only lightly blended in and the picture
// stays readable; intra blocks, the rare and costly ones, stand out.
const BLOCK_FILL_ALPHA = [0.18, 0.05, 0, 0.04];
const BLOCK_OUTLINE_ALPHA = [0.85, 0.3, 0.18, 0.25];
// Prediction blocks inside a split coding block: thin, faint lines.
const SUB_BLOCK_OUTLINE = '#ffffff40';
// Vectors shorter than this many screen pixels are drawn as dots; zero vectors
// are not drawn at all (no mark means "predicted from the same place").
const MIN_VECTOR_PX = 1.5;
// A vector's opacity grows with its length, so the many small vectors of a
// slow scene stay light and the large ones carry the eye: from the minimum at
// zero length to opaque at VECTOR_FULL_PX picture pixels, in a few steps (each
// step is one stroke call).
const VECTOR_MIN_ALPHA = 0.3;
const VECTOR_FULL_PX = 12;
const VECTOR_ALPHA_STEPS = 4;
// Arrow head length in screen pixels.
const ARROW_PX = 4;
// An intra direction mark is drawn when its block is at least this many screen pixels wide.
const MIN_INTRA_MARK_PX = 6;
// HEVC intraPredAngle by mode (H.265 Table 8-5), modes 2..34.
const HEVC_ANGLE = [32, 26, 21, 17, 13, 9, 5, 2, 0, -2, -5, -9, -13, -17, -21, -26, -32, -26, -21, -17, -13, -9, -5, -2, 0, 2, 5, 9, 13, 17, 21, 26, 32];
const HEVC_FIRST_ANGULAR = 2, HEVC_FIRST_VERTICAL = 18;
// VVC intraPredAngle by mode (H.266 Table 8-8), modes 2..66 (wide angles are not coded as modes).
const VVC_ANGLE = [32, 29, 26, 23, 20, 18, 16, 14, 12, 10, 8, 6, 4, 3, 2, 1, 0, -1, -2, -3, -4, -6, -8, -10, -12, -14, -16, -18, -20, -23, -26, -29,
  -32, -29, -26, -23, -20, -18, -16, -14, -12, -10, -8, -6, -4, -3, -2, -1, 0, 1, 2, 3, 4, 6, 8, 10, 12, 14, 16, 18, 20, 23, 26, 29, 32];
const VVC_FIRST_VERTICAL = 34;
// H.264 Intra 4x4 / 8x8 prediction directions (H.264 Table 8-2), as lines through the block (x, y):
// 0 vertical, 1 horizontal, 2 DC, 3 diagonal down-left, 4 diagonal down-right, 5 vertical-right,
// 6 horizontal-down, 7 vertical-left, 8 horizontal-up.
const H264_NXN_DIRECTION = [[0, 1], [1, 0], null, [1, -1], [1, 1], [0.5, 1], [1, 0.5], [-0.5, 1], [1, -0.5]];
// Intra_16x16 modes (Table 8-4): 0 vertical, 1 horizontal, 2 DC, 3 plane.
const H264_16X16_DIRECTION = [[0, 1], [1, 0], null, null];
const H264_MB = 16;
// AV1 directional y modes (V_PRED .. D67_PRED, symbols 1..8) by nominal angle in degrees (AV1 §7.11.2).
const AV1_DIRECTIONS = { 1: 90, 2: 180, 3: 45, 4: 135, 5: 113, 6: 157, 7: 203, 8: 67 };
// VP9 directional modes (V_PRED .. D63_PRED, 1..8) by angle (VP9 §8.5.1); DC 0 and TM 9 have none.
const VP9_DIRECTIONS = { 1: 90, 2: 180, 3: 45, 4: 135, 5: 117, 6: 153, 7: 207, 8: 63 };

/** The number of records in `records` (an Int16Array of packed records). */
export function recordCount(records) { return records ? Math.floor(records.length / HALFWORDS) : 0; }

/** The direction of an intra mode as a line `[dx, dy]` in picture coordinates, or null (planar, DC). */
export function intraDirection(codec, mode, size) {
  if (codec === 'av1' || codec === 'av2' || codec === 'vp9') {
    // AV2 records use AV1's y-mode numbering (nc-av2 tile_analysis).
    const degrees = (codec === 'vp9' ? VP9_DIRECTIONS : AV1_DIRECTIONS)[mode];
    if (degrees === undefined) return null;
    // AV1 angles: 90 is vertical (predicted from above), 180 horizontal.
    const radians = degrees * Math.PI / 180;
    return [Math.cos(radians), -Math.sin(radians)];
  }
  if (codec === 'vvc') {
    if (mode < HEVC_FIRST_ANGULAR) return null;
    const angle = VVC_ANGLE[mode - HEVC_FIRST_ANGULAR];
    return mode < VVC_FIRST_VERTICAL ? [32, -angle] : [-angle, 32];
  }
  if (codec === 'hevc') {
    if (mode < HEVC_FIRST_ANGULAR) return null;
    const angle = HEVC_ANGLE[mode - HEVC_FIRST_ANGULAR];
    // Horizontal modes predict from the left column, vertical ones from the top row.
    return mode < HEVC_FIRST_VERTICAL ? [32, -angle] : [-angle, 32];
  }
  return (size >= H264_MB ? H264_16X16_DIRECTION : H264_NXN_DIRECTION)[mode] ?? null;
}

/** A colour on a blue-to-red ramp for `t` in 0..1. */
function heat(t) {
  const clamped = Math.max(0, Math.min(1, t));
  const hue = 240 - 240 * clamped;
  return `hsla(${hue.toFixed(0)}, 90%, 50%, ${HEAT_ALPHA})`;
}

/**
 * Shares of one picture's records, by luma area: coding block sizes and
 * prediction, partition shapes, motion vector precision, transform sizes,
 * coded residual, mean QP, bits per pixel. `null` for no records.
 */
export function summarise(records, codec = 'hevc') {
  const mvUnits = units(codec).mv;
  const n = recordCount(records);
  if (!n) return null;
  const s = { area: 0, cbSize: {}, pred: {}, shape: {}, mvPrecision: {}, tbSize: {}, tbArea: 0, codedArea: 0,
    qpSum: 0, qpMin: Infinity, qpMax: -Infinity, qpDeltas: 0, bits: 0, inter: 0, zeroMv: 0, intraClass: {} };
  const add = (map, key, value) => { map[key] = (map[key] ?? 0) + value; };
  for (let i = 0; i < n; i++) {
    const r = i * HALFWORDS, kind = records[r + FIELD.kind], area = records[r + FIELD.w] * records[r + FIELD.h];
    if (kind === KIND.coding) {
      const pred = PRED_NAMES[records[r + FIELD.pred]], qp = records[r + FIELD.qp];
      s.area += area;
      add(s.cbSize, sizeName(records[r + FIELD.w], records[r + FIELD.h]), area);
      add(s.pred, pred, area);
      if (pred !== 'skip') add(s.shape, SHAPE_NAMES[records[r + FIELD.shape]] ?? '?', area);
      s.qpSum += qp * area; s.qpMin = Math.min(s.qpMin, qp); s.qpMax = Math.max(s.qpMax, qp);
      if (records[r + FIELD.flags] & FLAG.qpDeltaCoded && records[r + FIELD.qpDelta]) s.qpDeltas++;
      s.bits += records[r + FIELD.bits];
    } else if (kind === KIND.prediction) {
      if (records[r + FIELD.pred] === PRED.intra) {
        add(s.intraClass, INTRA_CLASS_NAMES[records[r + FIELD.cls]], area);
        continue;
      }
      const x = records[r + FIELD.mv0x], y = records[r + FIELD.mv0y];
      s.inter += area;
      if (!x && !y) s.zeroMv += area;
      add(s.mvPrecision, PRECISION_NAMES[Math.max(precision(x, mvUnits), precision(y, mvUnits))], area);
    } else if (kind === KIND.transform) {
      s.tbArea += area;
      add(s.tbSize, sizeName(records[r + FIELD.w], records[r + FIELD.h]), area);
      if (records[r + FIELD.flags] & FLAG.codedY) s.codedArea += area;
    }
  }
  return {
    cbSize: shares(s.cbSize), pred: shares(s.pred), shape: shares(s.shape), intraClass: shares(s.intraClass),
    mvPrecision: shares(s.mvPrecision), zeroMv: s.inter ? s.zeroMv / s.inter : null, tbSize: shares(s.tbSize),
    coded: s.area ? s.codedArea / s.area : 0, qp: s.area ? s.qpSum / s.area : null, qpRange: s.area ? [s.qpMin, s.qpMax] : null,
    qpDeltas: s.qpDeltas, bitsPerPixel: s.area ? s.bits / s.area : 0,
  };
}

/** Motion vector precisions by `precision` level: 0 integer, 1 half, 2 quarter, 3 eighth, 4 sixteenth sample (VVC). */
export const PRECISION_NAMES = ['integer', 'half', 'quarter', 'eighth', 'sixteenth'];
/**
 * The share categories a codec's statistics always list (analysis-view.js), so a
 * category that first turns up mid-stream does not lengthen the line: the
 * prediction types every codec codes, the four partition shapes every codec
 * has (whole, halved either way, split; H.264 also Intra 4x4's sixteen), the intra classes
 * (planar, DC, angular, and the other modes of AV1, VP9 and AV2: Paeth, smooth, CfL, TM) and every motion vector precision its units can express.
 */
export function shareCategories(codec) {
  return {
    pred: ['intra', 'inter', 'skip'],
    shape: codec === 'h264' ? [...SHAPE_NAMES.slice(0, 4), H264_INTRA_4X4] : SHAPE_NAMES.slice(0, 4),
    intraClass: codec === 'h264' ? INTRA_CLASS_NAMES.slice(0, 3) : INTRA_CLASS_NAMES,
    mvPrecision: PRECISION_NAMES.slice(0, Math.log2(units(codec).mv) + 1),
  };
}
/** 0 integer, 1 half, 2 quarter, 3 eighth, 4 sixteenth sample, for vectors of `per` units per sample. */
function precision(v, per) {
  const fraction = ((v % per) + per) % per;
  if (fraction === 0) return 0;
  let step = per / 2, level = 1;
  while (fraction % step !== 0) { step /= 2; level++; }
  return level;
}

function sizeName(w, h) { return w === h ? String(w) : `${w}x${h}`; }

function shares(map) {
  const total = Object.values(map).reduce((a, b) => a + b, 0);
  return Object.fromEntries(Object.entries(map).map(([k, v]) => [k, total ? v / total : 0]));
}

/** Coding blocks at least this wide count as large in the difference summary. */
const LARGE_BLOCK = 32;

/**
 * One line comparing two views' mean summaries (RunningSummary.mean):
 * skip, intra and large-block shares by area, and mean QP (flagged when the
 * two codecs' QP scales differ). `labels` names the views.
 */
export function differenceSummary(a, b, [codecA, codecB], labels = ['A', 'B']) {
  const pct = value => `${Math.round(100 * (value ?? 0))}%`;
  const large = summary => Object.entries(summary.cbSize ?? {})
    .filter(([size]) => parseInt(size) >= LARGE_BLOCK).reduce((sum, [, share]) => sum + share, 0);
  const pair = (name, f) => `${name} ${f(a)} vs ${f(b)}`;
  const sameScale = units(codecA).qp.scale === units(codecB).qp.scale;
  const qp = summary => summary.qp == null ? '—' : summary.qp.toFixed(1);
  return `${labels[0]} vs ${labels[1]}, mean by area: ${[
    pair('skip', s => pct(s.pred?.skip)),
    pair('intra', s => pct(s.pred?.intra)),
    pair(`blocks ≥${LARGE_BLOCK}`, s => pct(large(s))),
    pair(sameScale ? 'QP' : 'QP (different scales)', qp),
  ].join(' · ')}`;
}

/**
 * Averages of `summarise` results over the frames seen since `reset`. Each
 * value is averaged over the frames that have it: a share map over the frames
 * where it has any entry (an intra frame has no motion vector shares), a number
 * over the frames where it is one (a frame without inter blocks has no zero-MV
 * share), so the mean shares of a map still sum to 100%.
 */
export class RunningSummary {
  constructor() { this.reset(); }
  reset() { this.frames = 0; this.sums = {}; this.scalars = {}; this.counts = {}; }
  add(summary) {
    if (!summary) return;
    this.frames++;
    for (const [key, value] of Object.entries(summary)) {
      if (value && typeof value === 'object' && !Array.isArray(value)) {
        if (!Object.keys(value).length) continue;
        const target = this.sums[key] ??= {};
        for (const [k, v] of Object.entries(value)) target[k] = (target[k] ?? 0) + v;
      } else if (typeof value === 'number') {
        this.scalars[key] = (this.scalars[key] ?? 0) + value;
      } else continue;
      this.counts[key] = (this.counts[key] ?? 0) + 1;
    }
  }
  /** The mean summary, or null before the first frame. */
  mean() {
    if (!this.frames) return null;
    const result = {};
    for (const [key, map] of Object.entries(this.sums)) {
      result[key] = Object.fromEntries(Object.entries(map).map(([k, v]) => [k, v / this.counts[key]]));
    }
    for (const [key, value] of Object.entries(this.scalars)) result[key] = value / this.counts[key];
    return result;
  }
}

/**
 * Draw `layers` (a Set of LAYERS names) of `records` on `context`, whose
 * transform maps picture coordinates to the target; `scale` is target pixels
 * per picture pixel (for one-pixel lines and size thresholds), `clip`
 * `{ x, y, width, height }` the visible picture region (records outside it
 * are skipped).
 */
export function drawOverlay(context, records, { codec, layers, scale, clip }) {
  const n = recordCount(records);
  if (!n || !layers.size) return;
  const px = 1 / scale, qpScale = units(codec).qp, mvUnits = units(codec).mv;
  const visible = r => records[r + FIELD.x] < clip.x + clip.width && records[r + FIELD.y] < clip.y + clip.height
    && records[r + FIELD.x] + records[r + FIELD.w] > clip.x && records[r + FIELD.y] + records[r + FIELD.h] > clip.y;
  context.save();
  context.lineWidth = px;
  // Each layer collects its rectangles into one path per style (Path2D) and draws
  // each path once: a few fill and stroke calls per frame instead of thousands of
  // per-block calls and opacity changes. The blocks of a layer do not overlap and
  // each outline lies inside its own block, so the picture is as drawing them one
  // by one.
  const paths = new Map();
  const pathFor = key => { if (!paths.has(key)) paths.set(key, new Path2D()); return paths.get(key); };
  const drawn = draw => { for (const [key, path] of paths) draw(key, path); paths.clear(); };
  // Heat maps first, under the outlines.
  if (layers.has('qp') || layers.has('bits')) {
    for (let i = 0; i < n; i++) {
      const r = i * HALFWORDS;
      if (records[r + FIELD.kind] !== KIND.coding || !visible(r)) continue;
      const w = records[r + FIELD.w], h = records[r + FIELD.h];
      const t = layers.has('qp')
        ? (records[r + FIELD.qp] - qpScale.low) / (qpScale.high - qpScale.low)
        : (Math.log2(Math.max(records[r + FIELD.bits], 1) / (w * h)) - BITS_PER_PIXEL_SCALE.low)
          / (BITS_PER_PIXEL_SCALE.high - BITS_PER_PIXEL_SCALE.low);
      pathFor(heat(t)).rect(records[r + FIELD.x], records[r + FIELD.y], w, h);
    }
    drawn((colour, path) => { context.fillStyle = colour; context.fill(path); });
  }
  if (layers.has('transforms')) {
    context.setLineDash([2 * px, 2 * px]);
    for (let i = 0; i < n; i++) {
      const r = i * HALFWORDS;
      if (records[r + FIELD.kind] !== KIND.transform || !visible(r)) continue;
      pathFor(records[r + FIELD.flags] & FLAG.codedY ? '#fff9' : '#fff4')
        .rect(records[r + FIELD.x] + px / 2, records[r + FIELD.y] + px / 2, records[r + FIELD.w] - px, records[r + FIELD.h] - px);
    }
    drawn((colour, path) => { context.strokeStyle = colour; context.stroke(path); });
    context.setLineDash([]);
  }
  if (layers.has('blocks')) {
    // Fills and outlines by prediction type (`fill:pred`, `outline:pred`).
    for (let i = 0; i < n; i++) {
      const r = i * HALFWORDS;
      if (records[r + FIELD.kind] !== KIND.coding || !visible(r)) continue;
      const pred = records[r + FIELD.pred];
      const x = records[r + FIELD.x], y = records[r + FIELD.y], w = records[r + FIELD.w], h = records[r + FIELD.h];
      if (BLOCK_FILL_ALPHA[pred] > 0) pathFor(`fill:${pred}`).rect(x, y, w, h);
      pathFor(`outline:${pred}`).rect(x + px / 2, y + px / 2, w - px, h - px);
    }
    const fills = [...paths].filter(([key]) => key.startsWith('fill:')), outlines = [...paths].filter(([key]) => key.startsWith('outline:'));
    for (const [key, path] of fills) {
      const pred = +key.split(':')[1];
      context.globalAlpha = BLOCK_FILL_ALPHA[pred]; context.fillStyle = PRED_COLOURS[pred]; context.fill(path);
    }
    for (const [key, path] of outlines) {
      const pred = +key.split(':')[1];
      context.globalAlpha = BLOCK_OUTLINE_ALPHA[pred]; context.strokeStyle = PRED_COLOURS[pred]; context.stroke(path);
    }
    paths.clear();
    context.globalAlpha = 1;
    // Prediction blocks that split their coding block: thin lines inside it.
    const inside = new Path2D();
    for (let i = 0; i < n; i++) {
      const r = i * HALFWORDS;
      if (records[r + FIELD.kind] !== KIND.prediction || records[r + FIELD.pred] === PRED.intra || !visible(r)) continue;
      // Zoomed out, a block under two screen pixels has no inside to outline (a negative size would draw outside it).
      if (Math.min(records[r + FIELD.w], records[r + FIELD.h]) <= 2 * px) continue;
      inside.rect(records[r + FIELD.x] + px, records[r + FIELD.y] + px, records[r + FIELD.w] - 2 * px, records[r + FIELD.h] - 2 * px);
    }
    context.strokeStyle = SUB_BLOCK_OUTLINE; context.stroke(inside);
  }
  if (layers.has('vectors')) drawVectors(context, records, n, px, visible, mvUnits);
  if (layers.has('intra')) drawIntra(context, records, n, px, codec, scale, visible);
  context.restore();
}

function drawVectors(context, records, n, px, visible, mvUnits) {
  context.strokeStyle = '#ffe14d';
  // One path per opacity step, so the whole layer is still a few stroke calls.
  for (let step = 0; step < VECTOR_ALPHA_STEPS; step++) {
    context.globalAlpha = VECTOR_MIN_ALPHA + (1 - VECTOR_MIN_ALPHA) * step / (VECTOR_ALPHA_STEPS - 1);
    context.beginPath();
    for (let i = 0; i < n; i++) {
      const r = i * HALFWORDS;
      if (records[r + FIELD.kind] !== KIND.prediction || records[r + FIELD.pred] === PRED.intra || !visible(r)) continue;
      const mvx = records[r + FIELD.mv0x], mvy = records[r + FIELD.mv0y];
      if (mvx === 0 && mvy === 0) continue;
      // The vector points to where the block was predicted from.
      const dx = mvx / mvUnits, dy = mvy / mvUnits;
      const length = Math.hypot(dx, dy);
      if (vectorAlphaStep(length) !== step) continue;
      const cx = records[r + FIELD.x] + records[r + FIELD.w] / 2, cy = records[r + FIELD.y] + records[r + FIELD.h] / 2;
      if (length < MIN_VECTOR_PX * px) { context.rect(cx - px / 2, cy - px / 2, px, px); continue; }
      const ex = cx + dx, ey = cy + dy, head = ARROW_PX * px, ux = dx / length, uy = dy / length;
      context.moveTo(cx, cy); context.lineTo(ex, ey);
      context.moveTo(ex - head * (ux - uy * 0.5), ey - head * (uy + ux * 0.5)); context.lineTo(ex, ey);
      context.lineTo(ex - head * (ux + uy * 0.5), ey - head * (uy - ux * 0.5));
    }
    context.stroke();
  }
  context.globalAlpha = 1;
}

/** The opacity step (0..VECTOR_ALPHA_STEPS-1) of a vector `length` picture pixels long. */
export function vectorAlphaStep(length) {
  return Math.min(VECTOR_ALPHA_STEPS - 1, Math.floor(VECTOR_ALPHA_STEPS * length / VECTOR_FULL_PX));
}

function drawIntra(context, records, n, px, codec, scale, visible) {
  context.strokeStyle = '#ff9f80'; context.fillStyle = '#ff9f80';
  context.font = `${10 * px}px ui-monospace, monospace`; context.textAlign = 'center'; context.textBaseline = 'middle';
  context.beginPath();
  for (let i = 0; i < n; i++) {
    const r = i * HALFWORDS;
    if (records[r + FIELD.kind] !== KIND.prediction || records[r + FIELD.pred] !== PRED.intra || !visible(r)) continue;
    const w = records[r + FIELD.w], h = records[r + FIELD.h];
    if (Math.min(w, h) * scale < MIN_INTRA_MARK_PX) continue;
    const cx = records[r + FIELD.x] + w / 2, cy = records[r + FIELD.y] + h / 2;
    const direction = intraDirection(codec, records[r + FIELD.mode], w);
    if (!direction) {
      if (Math.min(w, h) * scale >= 2 * MIN_INTRA_MARK_PX) context.fillText(records[r + FIELD.cls] === INTRA_CLASS.dc ? 'DC' : 'P', cx, cy);
      continue;
    }
    // The line stays inside the block's shorter side (a 32x8 block's mark is 8 long, not 32).
    const half = 0.4 * Math.min(w, h) / Math.hypot(direction[0], direction[1]);
    context.moveTo(cx - direction[0] * half, cy - direction[1] * half);
    context.lineTo(cx + direction[0] * half, cy + direction[1] * half);
  }
  context.stroke();
}

/** The records of the blocks containing picture point (x, y): `{ coding, prediction, transform }` record offsets (or -1). */
export function recordsAt(records, x, y) {
  const found = { coding: -1, prediction: -1, transform: -1 };
  const names = ['coding', 'prediction', 'transform'];
  for (let i = 0, n = recordCount(records); i < n; i++) {
    const r = i * HALFWORDS, kind = records[r + FIELD.kind];
    if (kind > KIND.transform) continue;
    const rx = records[r + FIELD.x], ry = records[r + FIELD.y];
    if (x >= rx && y >= ry && x < rx + records[r + FIELD.w] && y < ry + records[r + FIELD.h]) found[names[kind]] = r;
  }
  return found;
}

/** A block's record as text lines (hover / tap). */
export function describeBlock(records, { coding, prediction, transform }, codec = 'hevc') {
  const mvUnits = units(codec).mv;
  const lines = [];
  const v = (r, field) => records[r + FIELD[field]];
  if (coding >= 0) {
    const pred = PRED_NAMES[v(coding, 'pred')];
    lines.push(`${pred} ${v(coding, 'w')}×${v(coding, 'h')} at (${v(coding, 'x')}, ${v(coding, 'y')}) · depth ${v(coding, 'depth')}`);
    if (pred !== 'skip') lines.push(`partition ${SHAPE_NAMES[v(coding, 'shape')] ?? '?'}`);
    const delta = v(coding, 'flags') & FLAG.qpDeltaCoded ? ` (Δ${v(coding, 'qpDelta')})` : '';
    lines.push(`QP ${v(coding, 'qp')}${delta} · ${v(coding, 'bits')} bits`);
  }
  if (prediction >= 0) {
    if (v(prediction, 'pred') === PRED.intra) {
      lines.push(`intra mode ${v(prediction, 'mode')} (${INTRA_CLASS_NAMES[v(prediction, 'cls')]}), chroma ${v(prediction, 'mode2')} · PB ${v(prediction, 'w')}×${v(prediction, 'h')}`);
    } else {
      const mv = [v(prediction, 'mv0x') / mvUnits, v(prediction, 'mv0y') / mvUnits];
      const how = v(prediction, 'pred') === PRED.inter ? `MVD (${v(prediction, 'mvd0x') / mvUnits}, ${v(prediction, 'mvd0y') / mvUnits})` : `mode ${v(prediction, 'mode')}`;
      lines.push(`PB ${v(prediction, 'w')}×${v(prediction, 'h')} · MV (${mv[0]}, ${mv[1]}) px · ref ${v(prediction, 'ref0')} · ${how}`);
    }
  }
  if (transform >= 0) {
    const flags = v(transform, 'flags');
    const planes = ['Y', 'Cb', 'Cr'].filter((_, i) => flags & (1 << i)).join('+') || 'none';
    lines.push(`TB ${v(transform, 'w')}×${v(transform, 'h')} · depth ${v(transform, 'depth')} · coded ${planes}${flags & FLAG.transformSkip ? ' · transform skip' : ''}`);
  }
  return lines;
}
