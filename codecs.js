// What the page needs to know about each codec, in picker order: its label,
// its native quantizer scale (the encoder's fixed-quantizer argument), the
// speed presets the UI offers (`presets`, names of the ladder PRESETS, Medium
// first), the spatial layer counts above one it offers (`spatialLayers`: two
// layers are operating points 0 / 1, three are 0 / 1 / 2; layered only at
// LAYERED_PRESETS), and how a recording is stored (IVF with a FourCC, or a raw
// Annex-B elementary stream with a file extension), and its analysis records' conventions
// (`analysis`: motion vector units per luma sample, the QP heat map's range and scale; H.264 /
// HEVC / VVC QP, AV1 / VP9 / AV2 qindex; analysis.js). What each codec
// supports beyond that (film grain, block QP, ...) comes from the codec module (options.js).
/**
 * The codec-independent speed ladder, as [name, label], Medium (each codec's
 * Default, what nc-web codes without a preset) first, then the quality-first rungs
 * Slow and Slower (Slower about 1.5-2.5x Medium's CPU; it was named Slow until
 * 2026-11-21) and the faster rungs.
 */
export const PRESETS = [['medium', 'Medium (default)'], ['slow', 'Slow'], ['slower', 'Slower'], ['veryslow', 'Veryslow'], ['fast', 'Fast'], ['faster', 'Faster'], ['veryfast', 'Veryfast'], ['ultrafast', 'Ultrafast']];
export const DEFAULT_PRESET = 'medium';
/** The presets a spatially layered (SVC) stream can be coded at. */
export const LAYERED_PRESETS = ['medium', 'fast'];

export const CODECS = {
  h264: { label: 'H.264', quantizer: { name: 'QP', min: 0, max: 51, initial: 32 }, presets: ['medium', 'slow', 'fast', 'faster', 'veryfast'], spatialLayers: [], annexB: '264', analysis: { mv: 4, qp: { low: 15, high: 51, scale: 'qp' } } },
  hevc: { label: 'HEVC', quantizer: { name: 'QP', min: 0, max: 51, initial: 32 }, presets: ['medium', 'slow', 'slower', 'veryslow', 'fast', 'faster'], spatialLayers: [], annexB: 'hevc', analysis: { mv: 4, qp: { low: 15, high: 51, scale: 'qp' } } },
  av1: { label: 'AV1', quantizer: { name: 'qindex', min: 1, max: 255, initial: 180 }, presets: ['medium', 'slow', 'slower', 'veryslow', 'fast', 'faster', 'veryfast', 'ultrafast'], spatialLayers: [2, 3], ivf: 'AV01', analysis: { mv: 8, qp: { low: 40, high: 255, scale: 'qindex' } } },
  vvc: { label: 'VVC', quantizer: { name: 'QP', min: 0, max: 63, initial: 32 }, presets: ['medium', 'slow', 'slower', 'veryslow', 'fast', 'faster'], spatialLayers: [], annexB: 'vvc', analysis: { mv: 16, qp: { low: 15, high: 63, scale: 'qp' } } },
  vp9: { label: 'VP9', quantizer: { name: 'qindex', min: 0, max: 255, initial: 180 }, presets: ['medium', 'slow', 'slower', 'fast', 'faster', 'veryfast'], spatialLayers: [2, 3], ivf: 'VP90', analysis: { mv: 8, qp: { low: 40, high: 255, scale: 'qindex' } } },
  av2: { label: 'AV2', quantizer: { name: 'qindex', min: 0, max: 255, initial: 180 }, presets: ['medium', 'slow', 'slower', 'veryslow', 'fast', 'faster', 'veryfast'], spatialLayers: [], ivf: 'AV02', analysis: { mv: 8, qp: { low: 40, high: 255, scale: 'qindex' } } },
};

/** The download's file extension for `codec`. */
export function streamExtension(codec) {
  return CODECS[codec].ivf ? 'ivf' : CODECS[codec].annexB;
}
