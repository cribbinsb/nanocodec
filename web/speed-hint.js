// A lighter configuration for a live view whose encoder is too slow for its
// frame rate on this machine (app.js shows it under the session line). The
// codecs, not the page, set the rate on slower machines
// (docs/handoff/browser-demo.md, "Where the page's time goes"), so instead of
// leaving the visitor at "0.4x real time" the note says how long this machine
// takes to encode a frame of the view's settings and offers, as buttons, the
// heaviest lighter preset and the largest smaller picture size whose estimated
// encode time fits the frame interval. Nothing is applied without a click. Next to a pre-encoded
// stream the note only informs: that view's settings are the stream's, and the
// comparison is meant to stay as set up.
//
// The estimate scales the view's measured per-frame encode time (the encode
// worker's, with its source conversion) by PRESET_COST and by picture area
// (SIZE_COST_EXPONENT). It
// only picks the choices and is never shown: the delivered rate also depends on
// decoding, scoring, capture and the other view, which do not scale with this
// view's settings and, on few cores, share them (one CPU, 720p30 H.264 vs AV1:
// 640x360 was estimated to encode at 44 fps and the comparison then delivered
// 26 fps). The note shows only what was measured.
import { CODECS, PRESETS } from './codecs.js';
import { RESOLUTIONS } from './view-settings.js';

/**
 * Each preset's encode time relative to Medium (the Default), per codec: the WASM module in
 * Node, 60 frames of mot17-mall-walk at 640x360 and at 1280x720, CBR at 300 kbps
 * per 640x360 area, two rounds each (2026-11-14; the machine was loaded, so the
 * ratios are good to about 15%). Spatially layered (SVC) streams are not estimated.
 * A preset without a cost is never offered as lighter.
 * Each codec's slowest rung (veryslow or slower; 0.5.0's slow) and the quality rungs below it cost their
 * native whole-encode time ratio to Medium (Graviton 3/4 and Zen 5, 720p CBR 600, docs/handoff/presets.md
 * "The ladder"; not measured in WASM yet), so a view coded at one that falls behind is offered the rungs
 * below it. Slow's cost is its native whole-encode time ratio to Medium
 * (Graviton 3/4 and Zen 5, 720p CBR 600, docs/handoff/presets.md "The ladder"; not measured in
 * WASM yet). VVC Faster (VVC's Fast until 2026-11-21) keeps that Fast's cost; VVC Fast's is
 * 0.55 times its native time ratio to Faster, 1.30 (the same measurement as Slow's). AV1 Veryfast's cost is Faster's before base-only effort
 * (0.45) times its native Jetson cycle ratio to it (0.81, chart clips;
 * docs/handoff/av1-veryfast.md). AV1 Faster with base-only effort (2026-11-16) is that
 * 0.45 times its c8a chart-path time ratio, 1.094 (not measured in WASM yet). AV1 Veryfast
 * with base-only effort (2026-11-17) is the earlier 0.36 times its x86 instruction ratio, 1.049
 * (callgrind, chart clips, CBR 600 kbit/s; not measured in WASM yet). VP9 Fast with base-only
 * effort (2026-11-17) is the earlier 0.7 times its x86 instruction ratio, 1.038 (same method);
 * HEVC Fast with base-only effort (2026-11-17) the earlier 0.61 times 1.118 (same method).
 * AV2 Fast is the native Default / Fast ratio (Jetson 1.45-1.58x, docs/handoff/av2.md "AV2
 * Fast (`presets/av2/fast.toml`)", 0.66) times its base-only x86 instruction ratio, 1.047; AV2 Faster (2026-11-18) is
 * that 0.69 times its x86 instruction ratio to Fast, 0.786 (callgrind, chart clips, CBR
 * 600 kbit/s; neither measured in WASM yet). AV1's rungs of 2026-12-24 (docs/handoff/presets.md
 * "AV1 ladder, 2026-12-24") are the earlier numbers times x86 instruction ratios (five clips, 720p,
 * 150 frames, CBR 500 kbit/s; not measured in WASM yet): Veryfast 0.38 times 1.016, Ultrafast that
 * times 0.788, Fast 0.71 times 1.185, Veryslow the earlier Slower, Slower that times 0.843.
 * Veryfast with 16x16 blocks by price (2026-12-25, "AV1 veryfast by price") is its number then times
 * 1.088 (c8i instructions, four clips, CBR 600 kbit/s).
 * AV2 Veryfast (2026-12-24) is Faster's 0.54 times its ratio
 * to Faster, 0.71; Veryslow and Slower are their ratios to Medium (Jetson time and x86 instructions, log
 * mean, 720p CBR 600, docs/handoff/av2.md "The ladder from veryfast to veryslow"; not measured in WASM yet).
 */
export const PRESET_COST = {
  h264: { slow: 1.31, medium: 1, fast: 0.67, faster: 0.53, veryfast: 0.45 },
  hevc: { veryslow: 4.44, slower: 2.29, slow: 1.34, medium: 1, fast: 0.68, faster: 0.47 },
  av1: { veryslow: 3.0, slower: 2.53, slow: 1.48, medium: 1, fast: 0.84, faster: 0.49, veryfast: 0.42, ultrafast: 0.30 },
  vvc: { veryslow: 3.14, slower: 1.88, slow: 1.35, medium: 1, fast: 0.63, faster: 0.55 },
  vp9: { slower: 2.86, slow: 1.40, medium: 1, fast: 0.73, faster: 0.61, veryfast: 0.45 },
  av2: { veryslow: 4.47, slower: 2.38, slow: 1.32, medium: 1, fast: 0.69, faster: 0.54, veryfast: 0.38 },
};
/**
 * Encode time scales with picture area to this power. Less than linear: the
 * view's measured time includes scaling the clip's rendition to the view and
 * per-frame work that does not shrink with the picture. Measured in the page on
 * one CPU (speed-hint.py, 2026-11-14): 1280x720 -> 854x480 (area / 2.25) cut
 * the encode time 1.27x for AV1 Default and 1.55x for H.264 Default.
 */
const SIZE_COST_EXPONENT = 0.5;
/** The share of the frame interval an estimated encode may take (decode, capture and the page need the rest). */
const FIT_SHARE = 0.85;
/** A view is slow when it encodes below this share of its frame rate (app.js KEEPING_UP is the same). */
const SLOW_SHARE = 0.95;
/** Coded frames a view needs before its encode time is trusted (start-up and warm-up excluded). */
export const MIN_FRAMES = 30;
/** How often the note is recomputed while frames arrive. */
const UPDATE_INTERVAL_MS = 1000;
const PRESET_LABELS = Object.fromEntries(PRESETS);

const area = (width, height) => width * height;

/**
 * The lighter choices for a live view `config` that encodes at `encodeMs` per
 * frame, each `{ label, change }` (`change`: `{ preset }` or `{ width, height }`). An
 * option is the heaviest that fits the frame interval, else the lightest there is;
 * none when nothing lighter exists. A layered stream gets size choices only: its
 * presets are not estimated, and the lighter ones code a single layer.
 */
export function lighterChoices({ codec, preset, spatialLayers = 1, width, height, fps }, encodeMs) {
  const costs = PRESET_COST[codec], budget = FIT_SHARE * 1000 / fps, options = [];
  const atPreset = name => encodeMs * costs[name] / costs[preset];
  const atSize = (w, h) => encodeMs * (area(w, h) / area(width, height)) ** SIZE_COST_EXPONENT;
  if (spatialLayers === 1 && preset in costs) {
    const lighter = Object.keys(costs).filter(name => CODECS[codec].presets.includes(name) && costs[name] < costs[preset])
      .sort((a, b) => costs[b] - costs[a]);
    const pick = lighter.find(name => atPreset(name) <= budget) ?? lighter.at(-1);
    if (pick) options.push({ label: `Lighter: ${PRESET_LABELS[pick]}`, change: { preset: pick } });
  }
  const smaller = RESOLUTIONS.filter(([w, h]) => area(w, h) < area(width, height)).sort((a, b) => area(...b) - area(...a));
  const size = smaller.find(([w, h]) => atSize(w, h) <= budget) ?? smaller.at(-1);
  if (size) {
    const [w, h] = size;
    options.push({ label: `Smaller: ${w}×${h}`, change: { width: w, height: h } });
  }
  return options;
}

/** The note: hidden while every live view keeps up. */
export class SpeedHint {
  /** `element`: where the note goes; `onApply(index, change)`: a button was clicked for view `index`. */
  constructor(element, onApply) {
    this.element = element;
    this.onApply = onApply;
    this.updatedAt = 0;
  }
  clear() { this.element.hidden = true; this.element.replaceChildren(); this.updatedAt = 0; }
  /**
   * Recompute (at most every UPDATE_INTERVAL_MS) from `views`, one per panel:
   * `{ letter, config, encodeMs, frames }` (`encodeMs` null for a pre-encoded view).
   * `exact`: the source is exact, so a slow view slows the clip down instead of skipping frames.
   */
  update(views, exact) {
    const now = performance.now();
    if (now - this.updatedAt < UPDATE_INTERVAL_MS) return;
    this.updatedAt = now;
    const slow = views
      .map((view, index) => ({ ...view, index, load: view.encodeMs * view.config.fps / 1000 }))
      .filter(view => view.config.source === 'live' && view.frames >= MIN_FRAMES && view.encodeMs && view.load > 1 / SLOW_SHARE)
      .sort((a, b) => b.load - a.load)[0];
    if (!slow) { this.element.hidden = true; return; }
    const besideStream = views.some(view => view.config.source === 'reference');
    const { codec, preset, width, height, fps } = slow.config;
    const options = lighterChoices(slow.config, slow.encodeMs);
    const presetLabel = PRESET_LABELS[preset] ?? preset;
    const consequence = exact ? 'so the clip runs slower than real time' : 'so frames are skipped';
    const text = document.createElement('span');
    text.textContent = `Version ${slow.letter} (${CODECS[codec].label} ${presetLabel}, ${width}×${height}) takes ${Math.round(slow.encodeMs)} ms`
      + ` to encode a frame on this machine, and ${fps} fps leaves ${Math.round(1000 / fps)} ms, ${consequence}.`;
    const parts = [text];
    if (besideStream) {
      parts.push(document.createTextNode(' The other view plays a pre-encoded stream, so the settings stay as they are.'));
    } else if (options.length) {
      parts.push(document.createTextNode(' Try: '));
      for (const option of options) {
        const button = document.createElement('button');
        button.className = 'speed-option';
        button.textContent = option.label;
        button.addEventListener('click', () => { this.clear(); this.onApply(slow.index, option.change); });
        parts.push(button);
      }
    }
    this.element.replaceChildren(...parts);
    this.element.hidden = false;
  }
}
