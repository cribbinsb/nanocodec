// One-click showcases (app.js): ready-made comparisons that each set both views,
// and analysis, to show one thing the demo does. A view is `{ stream }` (a
// pre-encoded reference stream, reference.js manifest id), `{ match: true }` (live
// nanocodec at the other view's stream's settings, view-settings.js), `{ original:
// true }`, or `{ live }` (deep-link.js-style settings: codec, preset, size, frame rate,
// kbps; with `oneFrameDelay`, `spatialLayers` and the RTP `link` mode, link-panel.js LINK_MODES).

/** The opening comparison's stream: x264 medium on Four People (app.js OPENING_STREAM). */
export const OPENING_STREAM = 'xiph-four-people-x264-medium-854x480-30fps-400k';

const LIVE_480P = { width: 854, height: 480, fps: 30, kbps: 400, preset: 'medium' };

export const SHOWCASES = [
  {
    id: 'x264', label: 'x264 vs nanocodec',
    tip: 'A: x264 medium, pre-encoded with zerolatency. B: nanocodec H.264 live at the same size, frame rate and target bitrate.',
    views: [{ stream: OPENING_STREAM }, { match: true }],
  },
  {
    id: 'delay', label: 'One frame of delay',
    tip: 'Both AV1 live at the same settings; B may wait for the next frame before it codes one, which lets it use B frames. Both views are shown one frame later.',
    views: [{ live: { ...LIVE_480P, codec: 'av1' } }, { live: { ...LIVE_480P, codec: 'av1', oneFrameDelay: true } }],
  },
  {
    id: 'loss', label: 'Packet loss + LTR',
    tip: 'Both H.264 live at 400 kbps; B over RTP through a lossy network, repaired from long-term references on the receiver\'s feedback. Watch B\'s link timeline.',
    views: [{ live: { ...LIVE_480P, codec: 'h264' } }, { live: { ...LIVE_480P, codec: 'h264', link: 'lossy' } }],
  },
  {
    id: 'svc', label: 'AV1 spatial SVC',
    tip: 'A: AV1 live, one layer. B: AV1 live with a full and a half size layer: pick the layer shown under Advanced, or let B\'s link drop it.',
    views: [{ live: { ...LIVE_480P, codec: 'av1' } }, { live: { ...LIVE_480P, codec: 'av1', spatialLayers: 2 } }],
  },
  {
    id: 'analysis', label: 'Blocks & PSNR map',
    tip: 'The x264 comparison with analysis on: each block\'s prediction and vectors, and a map of PSNR against the source.',
    views: [{ stream: OPENING_STREAM }, { match: true }],
    analysis: ['blocks', 'vectors', 'psnr'],
  },
];
