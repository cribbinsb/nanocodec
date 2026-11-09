// One independent codec state per comparison view. No frames queue behind encoding.
// Pixel buffers circulate instead of being allocated per frame: the page sends
// each source frame in a buffer this worker returns with the result, and gives
// back each displayed RGBA buffer once a newer frame replaces it.
import init, { BrowserEncoder, BrowserDecoder } from './pkg/nc_web.js';
let encoder, decoder, wasm;
const spareRgba = [];
/** Copy the decoder's RGBA frame out of WASM memory into a reused buffer. */
function decodedRgba() {
  const length = decoder.width * decoder.height * 4;
  // Convert first: it may grow WASM memory, which detaches older buffers.
  const offset = decoder.rgba_frame();
  const view = new Uint8Array(wasm.memory.buffer, offset, length);
  let rgba = spareRgba.pop();
  if (!rgba || rgba.length !== length) rgba = new Uint8Array(length);
  rgba.set(view);
  return rgba;
}
function configureRate(c) {
  if (c.rateMode === 'cbr') encoder.set_rate_control(c.targetKbps, c.peakKbps, c.bufferMs);
  else encoder.disable_rate_control();
}
self.onmessage = async ({ data: message }) => {
  try {
    if (message.type === 'init') {
      wasm = await init();
      const c = message.config;
      encoder = new BrowserEncoder(c.codec, c.width, c.height, c.qp, c.fps, c.keyInterval, c.fast);
      decoder = new BrowserDecoder(c.codec);
      configureRate(c);
      self.postMessage({ type: 'ready' });
    } else if (message.type === 'keyframe') {
      encoder.request_keyframe();
    } else if (message.type === 'rate') {
      configureRate(message.config);
    } else if (message.type === 'recycle') {
      if (spareRgba.length < 2) spareRgba.push(new Uint8Array(message.buffer));
    } else if (message.type === 'frame') {
      const start = performance.now();
      const packet = encoder.encode(new Uint8Array(message.rgba));
      const encoded = performance.now();
      decoder.decode(packet);
      const rgba = decodedRgba();
      const decoded = performance.now();
      const psnr = encoder.quality(decoder);
      self.postMessage({ type: 'frame', id: message.id, timestamp: message.timestamp,
        packet, rgba, source: message.rgba, key: encoder.key, width: decoder.width, height: decoder.height,
        encodeMs: encoded - start, decodeMs: decoded - encoded, psnr, quantizer: encoder.quantizer, bufferFullness: encoder.buffer_fullness, bufferOverflows: encoder.buffer_overflows }, [packet.buffer, rgba.buffer, message.rgba]);
    }
  } catch (error) {
    self.postMessage({ type: 'error', message: error instanceof Error ? error.message : String(error) });
  }
};
