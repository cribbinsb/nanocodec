// Splits a stored stream into the per-frame packets the demo worker passes to
// BrowserDecoder.decode. Shared by the node benchmark (bench-runner.mjs) and the
// browser display benchmark (display-bench.py), so it uses no node modules.

const IVF_HEADER_BYTES = 32;
const IVF_FRAME_HEADER_BYTES = 12;

export function ivfFrames(bytes) {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const frames = [];
  for (let at = IVF_HEADER_BYTES; at + IVF_FRAME_HEADER_BYTES <= bytes.length;) {
    const size = view.getUint32(at, true);
    at += IVF_FRAME_HEADER_BYTES;
    frames.push(bytes.subarray(at, at + size));
    at += size;
  }
  return frames;
}

// Start offsets of every Annex-B start code (00 00 01, optionally preceded by a zero).
function nalStarts(bytes) {
  const starts = [];
  for (let i = 0; i + 3 <= bytes.length; i++) {
    if (bytes[i] === 0 && bytes[i + 1] === 0 && bytes[i + 2] === 1) {
      starts.push(i > 0 && bytes[i - 1] === 0 ? i - 1 : i);
      i += 2;
    }
  }
  return starts;
}

// One packet per picture: parameter sets and SEI attach to the following VCL NAL
// (our streams carry exactly one slice per picture).
export function annexBFrames(bytes, codec) {
  const starts = nalStarts(bytes);
  const frames = [];
  let first = starts[0];
  for (let n = 0; n < starts.length; n++) {
    const end = n + 1 < starts.length ? starts[n + 1] : bytes.length;
    let header = starts[n];
    while (bytes[header] === 0) header++;
    const nal = bytes[header + 1];
    const vcl = codec === 'h264' ? (nal & 0x1f) >= 1 && (nal & 0x1f) <= 5 : ((nal >> 1) & 0x3f) < 32;
    if (vcl) { frames.push(bytes.subarray(first, end)); first = end; }
  }
  return frames;
}

/** Packets of an IVF (AV1, VP9, AV2) or Annex-B (H.264, HEVC) stream. */
export function streamPackets(bytes, codec) {
  return ['h264', 'hevc'].includes(codec) ? annexBFrames(bytes, codec) : ivfFrames(bytes);
}
