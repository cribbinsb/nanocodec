// Start-up warm-up for the decode worker. V8 compiles each WASM function on its
// first call, so a fresh module decodes its first frame 5-10x slower than a
// warm one (72-155 ms at 720p) and its first second 1.7-3.4x slower
// (docs/results/competitor-yardsticks.md §3.5): what a viewer joining a stream
// sees. Before the first real packet, the worker decodes a tiny built-in
// stream of its codec (warmup/<codec>.ivf: eight 256x144 frames, one key and
// seven inter, made by tools/web/make-warmup.sh), converts each frame for both
// display paths and scores it, then discards everything. The functions compiled
// on the way are the ones the real stream needs.
//
// It never holds up a real frame for long: it yields to the event loop before
// every frame and stops as soon as `stop()` reports real data, so a packet that
// arrives mid-warm-up waits for at most one tiny frame (whose compilation the
// real frame would have paid for anyway).

const IVF_HEADER_BYTES = 32;
const IVF_FRAME_HEADER_BYTES = 12;

/** The packets of an IVF file. */
function ivfPackets(bytes) {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const packets = [];
  for (let at = IVF_HEADER_BYTES; at + IVF_FRAME_HEADER_BYTES <= bytes.length;) {
    const size = view.getUint32(at, true);
    at += IVF_FRAME_HEADER_BYTES;
    packets.push(bytes.subarray(at, at + size));
    at += size;
  }
  return packets;
}

/** Let queued messages (a real packet) run first. */
const yieldToEvents = () => new Promise(resolve => setTimeout(resolve, 0));

/**
 * Decode `codec`'s warm-up stream with a throwaway decoder of `module` unless
 * `stop()` turns true. Resolves to the milliseconds spent, or null when stopped
 * early or when the stream cannot be fetched (warm-up is only an optimisation).
 */
export async function warmUp(module, codec, stop) {
  const start = performance.now();
  let response;
  try {
    response = await fetch(new URL(`./warmup/${codec}.ivf`, import.meta.url));
  } catch {
    return null;
  }
  if (!response.ok || stop()) return null;
  const packets = ivfPackets(new Uint8Array(await response.arrayBuffer()));
  const decoder = new module.BrowserDecoder(codec);
  try {
    let source = null;
    for (const packet of packets) {
      await yieldToEvents();
      if (stop()) return null;
      decoder.decode(packet);
      decoder.rgba_frame();
      decoder.i420_frame();
      source ??= new Uint8Array(decoder.width * decoder.height * 4);
      decoder.psnr(source);
    }
  } finally {
    decoder.free();
  }
  return performance.now() - start;
}
