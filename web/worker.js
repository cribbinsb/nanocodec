// One independent codec state per comparison view. No frames queue behind encoding.
import init, { BrowserEncoder, BrowserDecoder } from './pkg/nc_web.js';
let encoder, decoder;
self.onmessage = async ({ data: message }) => {
  try {
    if (message.type === 'init') {
      await init();
      const c = message.config;
      encoder = new BrowserEncoder(c.codec, c.width, c.height, c.qp, c.fps, c.keyInterval, c.fast);
      decoder = new BrowserDecoder(c.codec);
      self.postMessage({ type: 'ready' });
    } else if (message.type === 'frame') {
      const start = performance.now();
      const packet = encoder.encode(new Uint8Array(message.rgba));
      const encoded = performance.now();
      const rgba = decoder.decode(packet);
      const decoded = performance.now();
      const psnr = encoder.quality(decoder);
      self.postMessage({ type: 'frame', id: message.id, timestamp: message.timestamp,
        packet, rgba, key: encoder.key, width: decoder.width, height: decoder.height,
        encodeMs: encoded - start, decodeMs: decoded - encoded, psnr }, [packet.buffer, rgba.buffer]);
    }
  } catch (error) {
    self.postMessage({ type: 'error', message: error instanceof Error ? error.message : String(error) });
  }
};
