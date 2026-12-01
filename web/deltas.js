// View B's numbers against view A's, shown under B's metrics (panel.js): how much
// smaller or larger its stream is, how much faster or slower it encodes and decodes,
// and how much better or worse its PSNR-YUV is. Only for views that code the same
// size and frame rate (otherwise the numbers measure different things) and that both
// code something (an Original view has none).

/** Whether two views' configs (panel.js `current`) give numbers that compare directly. */
export function comparable(a, b) {
  return Boolean(a && b) && a.source !== 'original' && b.source !== 'original'
    && a.width === b.width && a.height === b.height && a.fps === b.fps;
}

/** A ratio of two times as "1.4× faster" / "1.4× slower" (B against A), or null. */
function speed(a, b) {
  if (!(a > 0) || !(b > 0)) return null;
  const ratio = a / b;
  return ratio >= 1 ? { text: `${ratio.toFixed(1)}× faster`, better: ratio > 1 } : { text: `${(1 / ratio).toFixed(1)}× slower`, better: false };
}

/**
 * Each metric's delta of `b` against `a` (`{ bitrate, encode, decode, psnr }` in kbps,
 * ms, ms and dB, null where a view has none): `{ text, better }` or null.
 */
export function metricDeltas(a, b) {
  const bitrate = a.bitrate > 0 && b.bitrate > 0 ? (b.bitrate / a.bitrate - 1) * 100 : null;
  const psnr = Number.isFinite(a.psnr) && Number.isFinite(b.psnr) ? b.psnr - a.psnr : null;
  const signed = (value, digits) => `${value >= 0 ? '+' : '−'}${Math.abs(value).toFixed(digits)}`;
  return {
    bitrate: bitrate === null ? null : { text: `${signed(bitrate, 0)} %`, better: bitrate < 0 },
    encode: speed(a.encode, b.encode),
    decode: speed(a.decode, b.decode),
    psnr: psnr === null ? null : { text: `${signed(psnr, 2)} dB`, better: psnr > 0 },
  };
}
