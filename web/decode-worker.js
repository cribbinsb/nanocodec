// Decoder half of one comparison view; encode-worker.js is the other half.
// Packets arrive from the view's encode worker over a MessageChannel port
// with the source frame each was coded from (packed I420 of the view size,
// and its colour). This worker decodes them, measures PSNR against that
// source plane by plane (in WASM, off the encoder's path) and posts the frame
// to show, with every timing, to the page. A view playing a pre-encoded stream
// has no encode worker: the page posts the stream's packets on the same port
// with the captured frame (pipeline.js), which this worker converts to the
// view's size itself as the encode worker would; frames decoded only to keep
// the references (no capture attached) are not scored.
//
// Buffers circulate instead of being allocated per frame: the source buffer
// goes back to the page with the result, and the page gives back each
// displayed pixel buffer once the view no longer needs it.
//
// Decoded frames go out in the format the page's renderer asks for with each
// frame (renderer.js): packed I420 for a WebGL view, which converts on the GPU,
// or RGBA converted here in WASM for the CPU path, both with the source's
// colour matrix and range (colour.js).
//
// Spatial SVC (AV1 and VP9 with 2 or 3 spatial layers, config `spatialLayers`): the decoder keeps only the
// operating point the viewer picked (BrowserDecoder.set_operating_point: AV1
// drops the OBUs of other layers, AV1 section 7.18; VP9, which has no layer
// ids, decodes only the base frame of each [S0, S1] superframe, VP9 Annex B,
// and shows it). Dropping to the base takes effect at
// once; the full-size layer predicts from its own earlier pictures, which were
// not decoded meanwhile, so going back up waits for the key frame the page
// asks the encoder for (pipeline.js) and switches just before decoding it.
// A smaller base picture is shown scaled to the stream size (nc-web).
//
// Analysis (analysis-view.js): a view with analysis on gets a decode worker
// whose decoder keeps each picture's block records
// (BrowserDecoder.set_analysis), and every shown frame carries them as one
// packed Int16Array buffer (`analysis`), with `analysisState` 'on', or
// 'unsupported' for codecs whose decoder has none yet. Switching analysis
// replaces this worker with one recording or not (pipeline.js
// `switchDecoders`): the page posts it a 'replay' of the stream from its last
// key frame to the picture on screen, decoded here at once and answered with
// that picture ('replayed', as a 'frame'). With analysis on, a shown frame
// that has its source also carries the PSNR map (`errorMap`, error-map.js):
// the decoder's squared error per block against that source (nc-web
// `error_map`, which reuses the source the frame's `psnr` call unpacked),
// turned into dB here, off the page's thread. MS-SSIM is scored by a metrics
// worker this worker starts (metrics-worker.js): the newest shown frame
// whenever it is free, sent to the page as 'ms-ssim' with the capture's tick and the picture's own.
// RTP link (config.link, rtp-link.js): the coded frames arrive with their RTP
// packets, which go through the link's SFU and network emulator to an RTP
// receiver; what it delivers by the capture's source time is decoded, and the
// view shows the newest decoded picture. A capture for which nothing decodes
// shows the last decoded picture again (frozen, `link.frozen`): what the
// decoder really outputs, no concealment. PSNR is measured only on pictures
// decoded at that capture, against their own source frame. The receiver's
// loss feedback goes back to the encode worker on the packet port.
//
// A view with a frame of delay (messages with `delayed`; encode-worker.js): every
// picture is shown one frame after its own time, at the next capture, whatever
// order the pictures were coded in and whether or not they were coded at all (nc-web
// `decode_delayed`, `release_due`, `show_due`). So a message decodes the packets it
// brings and answers for the captures before its own: each result has the id, time and source of
// the capture whose picture it shows. Over an RTP link a picture may be late or lost:
// then the one before it stays, and a picture waiting for it is released at the
// link's playout deadline.
//
// When the source has ended (a message with `end`, pipeline.js `drain`) a link's time runs on, a frame at a
// time, until all that was sent has arrived or been given up: the pictures shown then answer no capture and go
// to the page as 'late'. 'ended' follows once there is nothing more to show.
import { MODULE_URL } from './wasm.js';
import { RtpLink, rtpTimestamp, timestampMs } from './rtp-link.js';
import { warmUp } from './warmup.js';
import { errorMap, errorMapBuffers } from './error-map.js';
import { tickAt, tickBefore } from './timeline.js';
import { ViewSourceFrame } from './view-source-frame.js';
import { PixelPool } from './pixel-pool.js';
// Started at once, awaited by 'init' (the message handler must exist synchronously).
const codecModule = import(MODULE_URL);
let module, decoder, wasm;
// A pre-encoded view's captured frames, placed at the view's size (view-source-frame.js).
let viewSource = null;
// The active operating point and any operating point waiting for the next key frame.
let currentOperatingPoint = 0, pendingOperatingPoint = null;
// Analysis: 'off', 'on' or 'unsupported' (this codec's decoder records nothing).
let analysisState = 'off';
// The colour frames are shown in: the latest source's (colour.js).
let displayColour = 'bt709';
// Set by the first real packet: start-up warm-up (warmup.js) stops then.
let realData = false;
// The RTP link (null for the bitstream link), the packet port (feedback goes back on
// it), the coded frames sent and not yet decoded or given up, by RTP timestamp, and
// the last picture shown ({ pixels, format, ...sizes }) for frozen captures.
let link = null, packetPort = null, lastPicture = null;
const pending = new Map();
// With a frame of delay: the captures whose pictures are settled but not yet due, in
// time order, and the coded frames decoded over the link and not yet shown, by source tick.
let settled = [];
// The view's codec, and whether it shows each picture one frame after its own.
let codec = null, delayed = false;
// One frame interval of the view (ms).
let frameMs = 0;
const decodedAhead = new Map();
// Coded frames older than this (ms of source time) are given up: their source is dropped.
const PENDING_MS = 5000;
// Returned display buffers kept for reuse: one per frame the page can hold in
// flight (MAX_FRAMES_IN_FLIGHT, pipeline.js) or on screen, so none is allocated in steady state.
const MAX_SPARE_PIXELS = 5;
const sparePixels = new PixelPool(MAX_SPARE_PIXELS);
/** Copy the decoder's latest frame, in `format` (RGBA in `colour`), out of WASM memory into a reused buffer. */
function decodedPixels(format, colour) {
  const { width, height } = decoder;
  const length = format === 'i420' ? width * height + 2 * Math.ceil(width / 2) * Math.ceil(height / 2) : width * height * 4;
  // Convert first: it may grow WASM memory, which detaches older buffers.
  const offset = format === 'i420' ? decoder.i420_frame() : decoder.rgba_frame(colour);
  const view = new Uint8Array(wasm.memory.buffer, offset, length);
  const pixels = sparePixels.take(length);
  pixels.set(view);
  return pixels;
}
/** Switch on the decoder's analysis records. */
function startAnalysis() {
  // AV2's pictures out of display order go through its decoder's general block layer, which records nothing.
  const recorded = !(delayed && codec === 'av2');
  analysisState = recorded && decoder.set_analysis(true) ? 'on' : 'unsupported';
}
/** The shown picture's packed block records, copied out of WASM memory (null without analysis). */
function analysisRecords() {
  if (analysisState !== 'on') return null;
  const offset = decoder.analysis_frame();
  return new Int16Array(wasm.memory.buffer, offset, decoder.analysis_length).slice().buffer;
}
// MS-SSIM (analysis mode): the metrics worker, whether it is scoring a frame,
// and the newest frame waiting for it ({ tick, pictureTick, width, height }, its lumas in `scoreLuma`).
let metrics = null, metricsBusy = false, nextScore = null;
// The newest shown frame's luma and its source's, copied here every frame (the decoder
// and the source move on) into the same two buffers, which go to the metrics worker
// once a second and come back with the score: no allocation per frame (two 0.9 MB
// copies a 720p frame once were ~110 MB/s of garbage for two views at 30 fps).
let scoreLuma = { reference: null, distorted: null };
/**
 * A score starts at most this often (ms), whatever the frame rate: each costs
 * ~110 ms of CPU at 720p, which competes with the encoders and decoders on a
 * busy machine. Scoring every frame it could took a slowed 1280x720 + 640x360
 * comparison from 244 to 74 delivered frames (web/tests/psnr-map.py, 2026-11-14).
 * The newest frame waits for the next slot, so a paused frame is scored within it.
 */
const SCORE_INTERVAL_MS = 1000;
// When the last score started, and the timer for the next slot (0: none).
let lastScoreAt = -Infinity, scoreTimer = 0;
/** Start the metrics worker on the codec module (`wasmModule`, compiled by the page). */
function startMetrics(wasmModule) {
  metrics = new Worker(new URL('./metrics-worker.js', import.meta.url), { type: 'module' });
  metrics.onmessage = ({ data }) => {
    if (data.type === 'error') { self.postMessage(data); return; }
    self.postMessage({ type: 'ms-ssim', tick: data.tick, pictureTick: data.pictureTick, value: data.value, ms: data.ms });
    // The scored buffers come back for the next copies, unless a newer frame took new ones meanwhile.
    if (!scoreLuma.reference) scoreLuma = { reference: new Uint8Array(data.reference), distorted: new Uint8Array(data.distorted) };
    metricsBusy = false;
    sendScore();
  };
  metrics.postMessage({ type: 'init', wasmModule });
}
/**
 * Keep the frame shown at `tick` (scored against `source`, packed I420) as the next to score, replacing an
 * unscored one; `pictureTick`: its own tick, older over a link.
 */
function queueScore(tick, source, pictureTick = tick) {
  if (!metrics || !source) return;
  const width = decoder.error_map_width, height = decoder.error_map_height;
  // After the frame's psnr call: the scored size is the source's. The copy may grow
  // WASM memory (detaching older views), so the view is made after it.
  const offset = decoder.scored_luma(), length = width * height;
  if (scoreLuma.reference?.length !== length) scoreLuma = { reference: new Uint8Array(length), distorted: new Uint8Array(length) };
  scoreLuma.distorted.set(new Uint8Array(wasm.memory.buffer, offset, length));
  scoreLuma.reference.set(new Uint8Array(source, 0, length));
  nextScore = { tick, pictureTick, width, height };
  sendScore();
}
/** Hand the metrics worker the waiting frame if it is free and its slot has come (SCORE_INTERVAL_MS). */
function sendScore() {
  if (metricsBusy || !nextScore) return;
  const wait = lastScoreAt + SCORE_INTERVAL_MS - performance.now();
  if (wait > 0) {
    scoreTimer ||= setTimeout(() => { scoreTimer = 0; sendScore(); }, wait);
    return;
  }
  lastScoreAt = performance.now();
  metricsBusy = true;
  const { reference, distorted } = scoreLuma, score = { ...nextScore, reference: reference.buffer, distorted: distorted.buffer };
  nextScore = null; scoreLuma = { reference: null, distorted: null };
  metrics.postMessage({ type: 'score', ...score }, [score.reference, score.distorted]);
}
/** The PSNR map of the decoder's latest frame against `result`'s source, scored last (null without analysis or a source). */
function blockErrors(result) {
  if (analysisState !== 'on' || !result.source) return null;
  const offset = decoder.error_map();
  const sums = new Uint32Array(wasm.memory.buffer, offset, decoder.error_map_length);
  return errorMap(sums, decoder.error_map_width, decoder.error_map_height);
}
/**
 * Decode one coded frame and score it against its source. `decodeMs` is the
 * decoder alone; `decodeStageMs` is all the time the frame held this worker.
 * A repeat (frame hold: nothing coded) shows the last decoded frame again.
 */
/** Before decoding a key frame: take up an operating point waiting for one (a larger spatial layer). */
function switchAtKey(key) {
  if (!key || pendingOperatingPoint === null) return;
  currentOperatingPoint = pendingOperatingPoint;
  decoder.set_operating_point(pendingOperatingPoint);
  pendingOperatingPoint = null;
}
function decodeFrame({ capture, packet, ...coded }) {
  const start = performance.now();
  switchAtKey(coded.key);
  if (!coded.repeat) decoder.decode(packet);
  const decoded = performance.now();
  const shown = coded.repeat || !('frame_shown' in decoder) || decoder.frame_shown;
  if (shown && capture) Object.assign(coded, viewSource.place(capture));
  return { ...scored({ ...coded, packet }, shown), decodeMs: decoded - start, decodeStageMs: performance.now() - start };
}
/** `coded` with the size and layer of the picture on display and, if it is `shown`, its PSNR against `coded`'s source. */
function scored(coded, shown) {
  const psnr = shown && coded.source && decoder.width > 0 ? decoder.psnr(new Uint8Array(coded.source)) : null;
  return { ...coded, psnr, shown, width: decoder.width, height: decoder.height,
    streamWidth: decoder.stream_width, streamHeight: decoder.stream_height, spatialId: decoder.spatial_id };
}
/**
 * Decode a message's coded frames (`coded`; the page's renderer format in
 * `display`) and post the last as `type`, with its pixels, records and every
 * timing, to the page.
 */
function decodeAndPost(type, message) {
  // Several coded frames: frame 0 after the start-up lookahead, the frames a
  // pre-encoded stream skipped, or a replay; the last is shown, the `earlier` ones counted.
  const decoded = message.coded.map(decodeFrame);
  if (!decoded.at(-1).shown && decoder.width === 0) {
    const transfer = decoded.flatMap(d => [d.packet.buffer, d.source]).filter(Boolean);
    self.postMessage({ type, id: message.id, held: true }, transfer);
    return;
  }
  postShown(type, message.id, decoded, message);
}
/** Post the picture on display, that of the last of `decoded` (decode results), as `type` in answer to capture `id`; the others go as `earlier`. */
function postShown(type, id, decoded, message) {
  const result = decoded.at(-1), earlier = decoded.slice(0, -1);
  const displayStart = performance.now();
  const format = message.display === 'i420' ? 'i420' : 'rgba';
  // The last colour seen (frames decoded only for their references carry none).
  if (result.colour) displayColour = result.colour;
  const pixels = decodedPixels(format, displayColour);
  // After the pixels: packing may grow WASM memory too, and is copied at once.
  const analysis = analysisRecords(), errors = blockErrors(result);
  // A replay's frames carry no timestamp: the page names the tick on screen.
  queueScore(message.tick ?? tickAt(result.timestamp), result.source);
  result.decodeStageMs += performance.now() - displayStart;
  const transfer = [pixels.buffer, ...decoded.flatMap(d => [d.packet.buffer, d.source]).filter(Boolean), ...(analysis ? [analysis] : []),
    ...(errors ? errorMapBuffers(errors) : [])];
  self.postMessage({ type, ...result, id, colour: displayColour, earlier, format, pixels, width: decoder.width,
    height: decoder.height, streamWidth: decoder.stream_width, streamHeight: decoder.stream_height,
    spatialId: decoder.spatial_id, bufferFullness: message.bufferFullness, bufferOverflows: message.bufferOverflows,
    analysis, analysisState, errorMap: errors }, transfer);
}
/** Copy of the shown picture's pixels (the posted buffer goes to the page). */
function keepPicture(result, pixels) {
  lastPicture = { pixels: pixels.slice(), format: result.format, width: result.width, height: result.height,
    streamWidth: result.streamWidth, streamHeight: result.streamHeight, spatialId: result.spatialId, pictureTick: result.pictureTick };
}
/** Which layer the shown picture is (the link monitor's "On screen"). */
function layerName(spatialId, spatialLayers) {
  if (spatialLayers < 2) return 'full picture';
  return spatialId === spatialLayers - 1 ? `full size (S${spatialId})` : `base layer S${spatialId}, upscaled`;
}
/**
 * One capture over the RTP link: send its coded frames' packets, decode what the
 * receiver delivers by the capture's time, and post the picture on screen.
 */
function receiveOverRtp(message) {
  const now = message.coded.at(-1).timestamp;
  postReceived({ id: message.id, now, sent: message.coded, ...newestReceived(message, now) }, message);
}
/** `exchange` without a frame of delay, where the newest picture received is shown, and that picture's tick. */
function newestReceived(message, now) {
  let pictureTick;
  const received = exchange(message, now, (unit, coded, timestamp) => {
    decoder.decode(unit);
    const isShown = !('frame_shown' in decoder) || decoder.frame_shown;
    if (isShown) pictureTick = tickAt(coded?.timestamp ?? timestampMs(timestamp));
    return isShown;
  });
  return { ...received, pictureTick };
}
/**
 * The link's work at source time `now`: send the message's coded frames, `decode` each
 * unit the receiver delivers (`decode(unit, coded, timestamp)`: whether it is shown) and
 * send the loss feedback. Whether a picture was decoded, the coded frame it came from
 * (its source scores it) and the decoder's time.
 */
function exchange(message, now, decode) {
  for (const coded of message.coded) {
    if (coded.repeat || !coded.rtp) continue;
    // With a frame of delay a frame is coded, and so sent, at the capture after its own.
    const sentAt = delayed ? now : coded.timestamp;
    link.send(coded.rtp, sentAt, coded.key);
    if (coded.repairing && !coded.key) link.repaired(sentAt);
    pending.set(rtpTimestamp(coded.timestamp), coded);
  }
  let decodedNow = false, shown = null, refused = false, decodeMs = 0;
  const decodedUnits = [];
  for (const { unit, timestamp, key, frameIds } of link.receive(now)) {
    const coded = pending.get(timestamp);
    pending.delete(timestamp);
    // As over the bitstream link: back up to a larger layer at the key the page asked for.
    switchAtKey(key);
    const decodeStart = performance.now();
    let isShown = false;
    try {
      isShown = decode(unit, coded, timestamp);
    } catch {
      refused = true;
      continue;
    } finally {
      decodeMs += performance.now() - decodeStart;
    }
    decodedUnits.push(frameIds);
    if (isShown) { decodedNow = true; shown = coded ?? null; }
  }
  for (const [timestamp, coded] of pending) if (coded.timestamp < now - PENDING_MS) pending.delete(timestamp);
  const items = link.feedback(decodedUnits, refused);
  if (items.length) packetPort.postMessage({ type: 'feedback', items });
  return { decodedNow, shown, decodeMs };
}
/**
 * Answer capture `id`, of source time `now`, over the link: the picture on display if it
 * is new (`decodedNow`, from coded frame `shown`), else the last one again. `sent`: the coded frames it reports;
 * `pictureTick`: the new picture's own source tick, older than the capture's by its time on the network.
 * `late`: it answers no capture, the source having ended (`runOut`); without a new picture only the link's state goes.
 */
function postReceived({ id, now, sent, decodedNow, shown, decodeMs, pictureTick, late = false }, message) {
  const type = late ? 'late' : 'frame';
  // The coded frames are the page's record of what was sent (bitrate, download).
  const record = sent.filter(c => !c.repeat && c.rtp).map(c => ({ ...c, rtp: null, psnr: null, decodeMs: null, source: null }));
  const transfer = record.map(c => c.packet.buffer);
  const state = layers => link.state(layerName(decoder.spatial_id, layers));
  const spatialLayers = link.layers.spatialLayers;
  if (decodedNow) {
    const start = performance.now();
    const psnr = shown?.source && decoder.width > 0 ? decoder.psnr(new Uint8Array(shown.source)) : null;
    if (shown?.colour) displayColour = shown.colour;
    const format = message.display === 'i420' ? 'i420' : 'rgba';
    const pixels = decodedPixels(format, displayColour);
    // After the pixels, as decodeAndPost: the shown picture's records and PSNR map, and its MS-SSIM queued.
    const analysis = analysisRecords(), errors = shown?.source ? blockErrors(shown) : null;
    queueScore(tickAt(now), shown?.source, pictureTick);
    const result = { width: decoder.width, height: decoder.height, streamWidth: decoder.stream_width, streamHeight: decoder.stream_height,
      spatialId: decoder.spatial_id, format, pictureTick };
    keepPicture(result, pixels);
    // `decodeMs`: the decoder alone, every unit decoded at this capture; the stage adds scoring and the display copy.
    self.postMessage({ type, id, ...result, timestamp: now, key: Boolean(shown?.key), repeat: false, quantizer: shown?.quantizer ?? null,
      encodeMs: null, psnr, decodeMs, decodeStageMs: decodeMs + performance.now() - start, packet: new Uint8Array(0),
      earlier: record, colour: displayColour, pixels, source: shown?.source, bufferFullness: message.bufferFullness,
      bufferOverflows: message.bufferOverflows, analysis, analysisState, errorMap: errors, link: state(spatialLayers) },
    [pixels.buffer, shown?.source, ...transfer, ...(analysis ? [analysis] : []), ...(errors ? errorMapBuffers(errors) : [])].filter(Boolean));
    return;
  }
  if (!lastPicture || late) {
    self.postMessage({ type, id, held: true, earlier: record, link: state(spatialLayers) }, transfer);
    return;
  }
  // Frozen (or between two frames still in flight): the last picture again.
  const pixels = lastPicture.pixels.slice();
  self.postMessage({ type: 'frame', id, ...lastPicture, pixels, timestamp: now, key: false, repeat: true, quantizer: null,
    encodeMs: null, psnr: null, decodeMs: null, decodeStageMs: 0, packet: new Uint8Array(0), earlier: record, colour: displayColour,
    bufferFullness: message.bufferFullness, bufferOverflows: message.bufferOverflows, analysisState, link: state(spatialLayers) },
  [pixels.buffer, ...transfer]);
}
/**
 * One capture of a view with a frame of delay (see the file comment): decode what it
 * settled, then show the pictures of the captures before it.
 */
function receiveDelayed(message) {
  const now = message.timestamp;
  let decodeMs = 0;
  if (link) {
    decodeMs = decodeAhead(message, now);
  } else {
    for (const coded of message.coded) {
      const start = performance.now();
      switchAtKey(coded.key);
      if (!coded.repeat) decoder.decode_delayed(coded.packet, tickAt(coded.timestamp));
      coded.decodeMs = performance.now() - start;
    }
  }
  settled.push(...message.coded);
  settled.sort((a, b) => a.timestamp - b.timestamp);
  while (settled.length && settled[0].timestamp < now) {
    const coded = settled.shift();
    if (link) showReceived(coded, now, decodeMs, message); else showSettled(coded, message);
    decodeMs = 0;
  }
}
/** `exchange` with a frame of delay: every picture received is decoded and waits for its time. The decoder's time. */
function decodeAhead(message, now) {
  return exchange(message, now, (unit, coded, timestamp) => {
    const tick = tickAt(coded?.timestamp ?? timestampMs(timestamp));
    decoder.decode_delayed(unit, tick);
    if (coded) decodedAhead.set(tick, coded);
    return true;
  }).decodeMs;
}
/** The source has ended: what the encoder still held (`message`), then what is still on its way over a link. */
function receiveEnd(message) {
  // No time: the source gave no capture at all.
  if (message.timestamp !== undefined) {
    if (delayed) receiveDelayed(message);
    if (link) runOut(message);
  }
  self.postMessage({ type: 'ended' });
}
/** Run the link's time on from the end of the source (`message`) until nothing more can come, and show what does. */
function runOut(message) {
  const lastCapture = message.timestamp - frameMs;
  // With a frame of delay `receiveDelayed` has taken the message's own frames.
  let now = delayed ? message.timestamp + frameMs : message.timestamp, sent = delayed ? [] : message.coded;
  for (let settledNow = false; !settledNow; now += frameMs) {
    const step = { ...message, coded: sent };
    const received = delayed ? { decodeMs: decodeAhead(step, now), ...pictureDue(now) } : newestReceived(step, now);
    postReceived({ id: null, now: lastCapture, sent, ...received, late: true }, message);
    sent = [];
    settledNow = link.settledAt(now);
  }
}
/** Show and score the picture of `coded`'s capture; a repeat, or one that never came, leaves the last one. */
function showSettled(coded, message) {
  const start = performance.now(), tick = tickAt(coded.timestamp);
  decoder.release_due(tick);
  decoder.show_due(tick);
  const result = scored(coded, true);
  postShown('frame', coded.id, [{ ...result, decodeStageMs: coded.decodeMs + performance.now() - start }], message);
}
/** Over the link, at source time `now`, in answer to `coded`'s capture: show the picture due. */
function showReceived(coded, now, decodeMs, message) {
  postReceived({ id: coded.id, now: coded.timestamp, sent: [coded], decodeMs, ...pictureDue(now) }, message);
}
/**
 * Put the picture due at source time `now` on display: whether it is a new one, its coded frame and its tick. Each is
 * due a constant time after its own, when the slowest packet has arrived: the two pictures
 * of a pair arrive together, so showing the newest received would skip every B frame.
 */
function pictureDue(now) {
  decoder.release_due(tickBefore(now - link.playoutMs));
  const decodedNow = decoder.show_due(tickBefore(now - link.arrivedMs)), tick = decoder.shown_label;
  const shown = decodedNow ? decodedAhead.get(tick) ?? null : null;
  for (const earlier of decodedAhead.keys()) if (earlier <= tick) decodedAhead.delete(earlier);
  return { decodedNow, shown, pictureTick: tick };
}
/** One frame from the encode worker: decode it and post it to the page. */
function receivePacket({ data: message }) {
  realData = true;
  try {
    if (message.held) {
      self.postMessage({ type: 'frame', id: message.id, held: true });
      return;
    }
    if (message.end) receiveEnd(message);
    else if (delayed) receiveDelayed(message);
    else if (link) receiveOverRtp(message);
    else decodeAndPost('frame', message);
  } catch (error) {
    self.postMessage({ type: 'error', message: error instanceof Error ? error.message : String(error) });
  }
}
self.onmessage = async ({ data: message }) => {
  try {
    if (message.type === 'init') {
      module = await codecModule;
      // The page posts the module it compiled once (wasm.js compiledModule).
      wasm = await module.default({ module_or_path: message.wasmModule });
      decoder = new module.BrowserDecoder(message.codec);
      // The view's picture size is the stream's: a smaller spatial layer decoded before any
      // full-size frame (VP9 over RTP, one layer frame at a time) is scaled and scored against it.
      decoder.set_stream_size(message.streamSize.width, message.streamSize.height);
      viewSource = new ViewSourceFrame(module, wasm);
      codec = message.codec; delayed = Boolean(message.delayed); frameMs = message.frameMs;
      currentOperatingPoint = message.operatingPoint || 0;
      pendingOperatingPoint = null;
      if (currentOperatingPoint) decoder.set_operating_point(currentOperatingPoint);
      if (message.analysis) { startAnalysis(); startMetrics(message.wasmModule); }
      link = message.link && message.link.mode !== 'bitstream'
        ? new RtpLink(module, message.codec, message.link, message.layers, message.frameMs, delayed ? message.frameMs : 0) : null;
      packetPort = message.port;
      message.port.onmessage = receivePacket;
      self.postMessage({ type: 'ready' });
      // Not awaited: real packets are handled as they come and stop it.
      if (message.warmUp !== false) {
        warmUp(module, message.codec, () => realData)
          .then(report => self.postMessage({ type: 'warmed', ...report }))
          .catch(error => console.warn('decoder warm-up failed:', error));
      }
    } else if (message.type === 'operating-point') {
      // Down to a smaller spatial layer at once; up to a larger one at the next key frame.
      if (message.operatingPoint >= currentOperatingPoint) {
        pendingOperatingPoint = null;
        currentOperatingPoint = message.operatingPoint;
        decoder.set_operating_point(message.operatingPoint);
      } else {
        pendingOperatingPoint = message.operatingPoint;
      }
    } else if (message.type === 'network') {
      link?.configure(message.network);
    } else if (message.type === 'replay') {
      realData = true;
      decodeAndPost('replayed', message);
    } else if (message.type === 'recycle') {
      sparePixels.give(message.buffer);
    }
  } catch (error) {
    self.postMessage({ type: 'error', message: error instanceof Error ? error.message : String(error) });
  }
};
