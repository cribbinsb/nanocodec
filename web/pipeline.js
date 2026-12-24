// The page side of the comparison pipeline: a capture worker that converts
// each captured picture for every view at that view's own size
// (capture-worker.js), and per view either a live encode worker and a decode
// worker joined by a MessageChannel (encode-worker.js, decode-worker.js); or,
// for a pre-encoded reference stream, the decode worker alone, to which the
// page passes the stream's packets with each captured frame; or, for the
// original source, a worker that only places the captured frame at the view's
// size and shows it (original-worker.js). The page never reads pixels back: it
// hands the capture worker a picture (capture.js).
//
// Frames are captured on the shared source timeline (timeline.js). Each view
// codes only the ticks of its own frame rate and holds its last picture in
// between; a pre-encoded view shows the stream's frame for that tick, first
// decoding any frames of the stream the capture skipped (each predicts from
// the one before). Several captures may be in flight at once
// (MAX_FRAMES_IN_FLIGHT), so each stage works on its own frame: encoders on
// frame N+1 while decoders finish frame N. Results are matched by capture id
// and released in capture order once every view that codes that tick has
// decoded it, so each view shows the newest tick it has, and views at the same
// rate show the same tick. The page captures nothing while the queue is full
// (`full`), which bounds the added latency.
//
// A view with a frame of delay (panel.current.oneFrameDelay) can show a capture
// only once its next one is captured, as its encoder waits for that. So that every view
// stays on one source picture, a capture is then released to all of them only when it is
// that much behind the newest one (`delayTicks`, `settled`), always by the same time.
//
// Switching analysis on or off (analysis-view.js) changes only the decoders
// (`switchDecoders`): once no capture is in flight, each view starts a
// decode worker with analysis records on or off and has it decode the view's stream again
// from its last key frame up to the picture on screen, so the new decoder holds
// the same references and shows the same picture (the bitstream is unchanged).
// Live encoders keep running and are given the new decoder's port. A live view
// keeps the packets since its last key frame for this (`sinceKey`); a
// pre-encoded view has its whole stream.
import { codesTick, tickAt, tickMs } from './timeline.js';
import { framesToDecode, streamFrameAtTick } from './reference.js';
import { SourcePicture } from './colour.js';
import { compiledModule } from './wasm.js';
import { lossRateHint } from './link-panel.js';

/**
 * Frames captured but not yet decoded by both views: one per stage (capture
 * worker, encoders, decoders, page), so every stage can work at once. Three
 * left a stage idle once capture became its own worker: headless Chromium,
 * H.264 vs AV1 Default at 30 fps, three interleaved rounds, delivered fps
 * 854x480 23.3 15.6 16.0 -> 23.3 28.0 22.5, 1280x720 13.2 10.5 15.9 -> 15.5 15.2 13.9.
 */
export const MAX_FRAMES_IN_FLIGHT = 4;
const NO_DELAY = 0;
const START_TIMEOUT_MS = 30000;
const LOAD_FAILED = 'Could not load the WASM codec. Build the demo with tools/web/build.sh, then serve the web directory over HTTP.';
/**
 * A live view keeps at most this many bytes of packets since its last key frame
 * for re-decoding (one key interval: 30 s at the default 300 kbps is ~1 MiB).
 * Past it the view cannot switch decoders in place until its next key frame,
 * and switching analysis restarts the comparison instead.
 */
const MAX_REPLAY_BYTES = 64 * 1024 * 1024;

const startWorker = script => new Worker(new URL(script, import.meta.url), { type: 'module' });

/** What every view has: its workers (the decode worker last) and the panel it shows on. */
class View {
  constructor(panel, workers, onMessage, onFailure) {
    this.panel = panel;
    this.workers = workers;
    this.decoder = workers.at(-1);
    this.onMessage = onMessage;
    // Pictures that came after the source's end, to be shown after every capture's.
    this.late = [];
    this.ended = false;
    this.failed = event => onFailure(new Error(event.message || LOAD_FAILED));
    this.ready = Promise.all(workers.map(worker => new Promise(resolve => {
      worker.onmessage = ({ data }) => { if (data.type === 'ready') resolve(); else onMessage(this, data); };
      worker.onerror = this.failed;
    })));
  }
  /** Whether this view shows each picture one frame after its own. */
  get delayed() { return Boolean(this.panel.current.oneFrameDelay); }
  /** Whether pictures are still to come when the source has ended: held back by the encoder, or on the network. */
  get runsOn() { return this.delayed || Boolean(this.overRtp); }
  /** Whether analysis is wanted for this view (analysis-view.js). */
  get analysisWanted() { return Boolean(this.panel.analysis?.enabled); }
  /**
   * Start the decode worker on `port`, where packets will arrive, with the
   * compiled codec module, recording analysis when the view's analysis is on
   * (analysis-view.js). `warmUp`: run the decoder's start-up warm-up (warmup.js).
   */
  initDecoder(port, wasmModule, warmUp = true) {
    this.analysing = this.analysisWanted;
    const { codec, link, spatialLayers = 1, temporalLayers = 1, fps, width, height } = this.panel.current;
    this.decoder.postMessage({ type: 'init', codec, port, analysis: this.analysing, warmUp, streamSize: { width, height },
      wasmModule, operatingPoint: +(this.panel.operatingPoint?.value ?? 0),
      link, layers: { spatialLayers, temporalLayers }, frameMs: 1000 / fps, delayed: this.delayed }, [port]);
  }
  /**
   * Replace the decode worker with one recording analysis as the view now wants, and
   * have it decode `replayFrames()` again; resolves to the result of the last of
   * them (the picture on screen, decode-worker.js 'replayed'), or null when the
   * view has shown nothing yet. Only while no capture is in flight.
   */
  async switchDecoder(wasmModule) {
    const old = this.decoder, worker = startWorker('./decode-worker.js');
    const channel = new MessageChannel();
    const replayed = new Promise((resolve, reject) => {
      worker.onmessage = ({ data }) => {
        if (data.type === 'ready') this.sendReplay(worker, resolve);
        else if (data.type === 'replayed') resolve(data);
        else if (data.type === 'error') reject(new Error(`Version ${this.panel.letter}: ${data.message}`));
      };
      worker.onerror = event => reject(new Error(event.message || LOAD_FAILED));
    });
    const analysing = this.analysing;
    this.decoder = worker;
    this.initDecoder(channel.port1, wasmModule, false);
    let result;
    try { result = await replayed; } catch (error) {
      worker.terminate(); this.decoder = old; this.analysing = analysing;
      throw error;
    }
    // Terminated meanwhile (a restart): `terminate` has ended the new worker too.
    if (this.terminated) return null;
    worker.onmessage = ({ data }) => this.onMessage(this, data);
    worker.onerror = this.failed;
    old.terminate();
    this.workers[this.workers.length - 1] = worker;
    await this.connectDecoder(channel.port2);
    return result.empty ? null : result;
  }
  /** Post the frames to decode again to a new decode worker, with the shown frame's source for its PSNR. */
  sendReplay(worker, resolve) {
    const frames = this.replayFrames(), original = this.panel.original;
    if (!frames.length) { resolve({ empty: true }); return; }
    const coded = frames.map(({ packet, key }) => ({ packet: packet.slice(), key, repeat: false, quantizer: null, encodeMs: null }));
    if (original) Object.assign(coded.at(-1), { source: original.i420.slice().buffer, colour: original.colour });
    worker.postMessage({ type: 'replay', coded, display: this.panel.renderer.format, tick: +this.panel.badge.dataset.tick },
      coded.flatMap(c => [c.packet.buffer, ...(c.source ? [c.source] : [])]));
  }
  /** Whether `switchDecoders` can re-decode this view's picture (see MAX_REPLAY_BYTES). */
  get replayable() { return true; }
  /** Note a decoded result's coded frames for `replayFrames` (a pre-encoded view has its stream). */
  retain() {}
  /** Ask for a key frame (only a live encoder can). */
  requestKeyframe() {}
  /** Apply the panel's current rate settings (only a live encoder has any). */
  updateRate() {}
  /** Apply the panel's current network settings (only a live view over RTP has any). */
  updateNetwork() {}
  /** End every worker, including a decode worker still replaying for `switchDecoder` (not yet in `workers`). */
  terminate() {
    this.terminated = true;
    for (const worker of new Set([...this.workers, this.decoder])) worker.terminate();
  }
}

/** A live nanocodec encode: the encoder takes frames from the capture worker and posts packets straight to the decoder. */
class LiveView extends View {
  constructor(panel, onMessage, onFailure) {
    super(panel, [startWorker('./encode-worker.js'), startWorker('./decode-worker.js')], onMessage, onFailure);
    this.encoder = this.workers[0];
    // The packets since the last key frame ({ packet, key }), and their
    // bytes; null past MAX_REPLAY_BYTES until the next key frame.
    this.sinceKey = [];
    this.sinceKeyBytes = 0;
    this.lastOperatingPoint = +(panel.operatingPoint?.value ?? 0);
    // The shown SVC layer changes on the fly: only the decode worker hears of it;
    // stepping up to a larger spatial layer (smaller operating-point index, e.g.
    // 2 -> 1 or 1 -> 0) asks the encoder for a key frame. The panel's control
    // outlives this view: `terminate` removes the listener (it held the view,
    // its workers and its replay packets after every restart).
    this.listening = new AbortController();
    panel.operatingPoint?.addEventListener('change', () => {
      const next = +panel.operatingPoint.value;
      const goingUp = next < this.lastOperatingPoint;
      this.lastOperatingPoint = next;
      this.decoder.postMessage({ type: 'operating-point', operatingPoint: next });
      if (goingUp) this.encoder.postMessage({ type: 'keyframe' });
    }, { signal: this.listening.signal });
  }
  terminate() { this.listening.abort(); this.sinceKey = null; super.terminate(); }
  /** Start both workers; the encoder takes its frames from `capturePort`. Resolves once both are ready. */
  init(capturePort, wasmModule) {
    const channel = new MessageChannel();
    this.initDecoder(channel.port1, wasmModule);
    this.encoder.postMessage({ type: 'init', config: this.panel.current, port: channel.port2, capturePort, wasmModule },
      [channel.port2, capturePort]);
    return this.ready;
  }
  codes(tick) { return codesTick(this.panel.current.step, tick); }
  requestKeyframe() { this.encoder.postMessage({ type: 'keyframe' }); }
  updateRate() { this.encoder.postMessage({ type: 'rate', config: this.panel.current }); }
  /** The running link's new network settings: to the decoder's emulated network, and their loss as loss-aware CBR's hint. */
  updateNetwork() {
    this.decoder.postMessage({ type: 'network', network: this.panel.current.link.network });
    const lossRate = lossRateHint(this.panel.current.link);
    if (lossRate !== null) this.encoder.postMessage({ type: 'loss-rate', lossRate });
  }
  /** Keep a decoded result's coded frames (frame holds code nothing) for `replayFrames`. */
  retain({ earlier = [], ...shown }) {
    if (!this.replaysStream) return;
    for (const coded of [...earlier, shown]) {
      if (coded.repeat) continue;
      if (coded.key) { this.sinceKey = []; this.sinceKeyBytes = 0; }
      if (!this.sinceKey) continue;
      this.sinceKeyBytes += coded.packet.byteLength;
      if (this.sinceKeyBytes > MAX_REPLAY_BYTES) this.sinceKey = null;
      else this.sinceKey.push({ packet: coded.packet, key: coded.key });
    }
  }
  /**
   * Over an RTP link the decoder's state is the link's too (what was lost, what the
   * receiver holds): a new decoder cannot take over in place, so analysis restarts. So it does
   * with a frame of delay, where the decoder also holds pictures not shown yet.
   */
  get replayable() { return this.sinceKey !== null && this.replaysStream; }
  get replaysStream() { return !this.overRtp && !this.delayed; }
  get overRtp() { return Boolean(this.panel.current.link && this.panel.current.link.mode !== 'bitstream'); }
  replayFrames() { return this.sinceKey; }
  /**
   * The encoder posts its packets to the new decoder from its next frame on;
   * resolves once it has the port, so no later capture can reach the old one
   * (captures come on another port, in no order with this message).
   */
  connectDecoder(port) {
    return new Promise(resolve => {
      this.decoderConnected = resolve;
      this.encoder.postMessage({ type: 'decoder', port }, [port]);
    });
  }
}

/**
 * The original source, uncompressed: the captured frames at the view's size, as
 * an encoder is given them. Nothing is coded, so there is no decoder to switch
 * for analysis.
 */
class OriginalView extends View {
  constructor(panel, onMessage, onFailure) {
    super(panel, [startWorker('./original-worker.js')], onMessage, onFailure);
    this.analysing = false;
  }
  get analysisWanted() { return false; }
  /** Start the worker; it takes its frames from `capturePort` itself. */
  init(capturePort, wasmModule) {
    const { width, height } = this.panel.current;
    this.decoder.postMessage({ type: 'init', port: capturePort, wasmModule, width, height }, [capturePort]);
    return this.ready;
  }
  codes(tick) { return codesTick(this.panel.current.step, tick); }
}

/** A pre-encoded reference stream (reference.js), decoded in the browser. */
class ReferenceView extends View {
  constructor(panel, onMessage, onFailure) {
    super(panel, [startWorker('./decode-worker.js')], onMessage, onFailure);
    // The stream of the settings the view started with (panel.js `prepare`).
    this.stream = panel.stream;
    // The last stream frame sent to the decoder (null before the first).
    this.last = null;
  }
  /** Start the decoder; source frames arrive on `capturePort` and go on with the stream's packets. */
  init(capturePort, wasmModule) {
    const channel = new MessageChannel();
    this.initDecoder(channel.port1, wasmModule);
    this.port = channel.port2;
    this.capturePort = capturePort;
    capturePort.onmessage = ({ data }) => this.submit(data);
    return this.ready;
  }
  codes(tick) { return streamFrameAtTick(this.stream, tick) !== null; }
  /** Send the decoder every stream frame up to the one of this capture's tick, with the captured frame of that one. */
  submit({ id, timestamp, frame: captured, display }) {
    const tick = tickAt(timestamp), target = streamFrameAtTick(this.stream, tick), { packets, step, entry } = this.stream;
    const frames = framesToDecode(this.last, target);
    this.last = target;
    // Packets are views into the fetched file: each frame gets its own copy to transfer.
    const coded = frames.map(frame => ({
      timestamp: tickMs(tick - (target - frame) * step), packet: packets[frame].slice(), key: frame % entry.keyInterval === 0,
      repeat: false, quantizer: null, encodeMs: null,
      capture: frame === target ? { frame: captured, width: this.panel.current.width, height: this.panel.current.height } : null,
    }));
    this.port.postMessage({ id, display, coded, bufferFullness: null, bufferOverflows: 0 }, [captured.data, ...coded.map(c => c.packet.buffer)]);
  }
  /** The stream frames from the key frame at or before the last one decoded up to it. */
  replayFrames() {
    if (this.last === null) return [];
    const { packets, entry } = this.stream, first = this.last - this.last % entry.keyInterval;
    return Array.from({ length: this.last - first + 1 }, (_, i) => ({ packet: packets[first + i], key: i === 0 }));
  }
  /** Stream packets go to the new decoder from the next capture on. */
  connectDecoder(port) { this.port.close(); this.port = port; }
  terminate() { this.port?.close(); this.capturePort?.close(); super.terminate(); }
}

export class Comparison {
  /**
   * `onFrame(results, originals, tick)`: every view that codes `tick` decoded it
   * (`results[i]` is view i's decode-worker result, or null for a view that holds
   * its picture; `originals[i]` view i's source frame, a colour.js SourcePicture, or null).
   * `onLate(i, result, original, tick)`: after the source's end, view i has a picture that was still on its way, to
   * show on its last tick. `onDrained()`: every view has shown its last one (`drain`).
   * `onError(error)`: a worker failed after start-up.
   */
  constructor(panels, { onFrame, onLate, onDrained, onError }) {
    this.onFrame = onFrame;
    this.onLate = onLate;
    this.onDrained = onDrained;
    this.onError = onError;
    this.closed = false;
    // Rejects start() while the workers are starting.
    this.startFailed = null;
    this.nextId = 0;
    // Capture id -> { tick, coding, results }, in capture order (Map keeps insertion order).
    this.inFlight = new Map();
    this.views = panels.map(panel => {
      const ViewKind = { live: LiveView, reference: ReferenceView, original: OriginalView }[panel.current.source];
      return new ViewKind(panel, (view, data) => this.receive(view, data), error => this.fail(error));
    });
    // How far behind the newest capture the views show, in ticks: one frame of the slowest view with a frame of delay.
    this.delayTicks = Math.max(NO_DELAY, ...this.views.map(view => (view.delayed ? view.panel.current.step : NO_DELAY)));
    // The newest tick each view codes, and the captures ({ tick, coding }) from the one on screen to the newest.
    this.newest = this.views.map(() => -1);
    this.captured = [];
    // The source has ended (`drain`): the views show up to this tick with no later capture (null while it runs).
    this.drainedTo = null;
    // Settled once the last capture is with the capture worker.
    this.handedOver = Promise.resolve();
    this.capture = startWorker('./capture-worker.js');
    this.capture.onmessage = ({ data }) => { if (!this.closed) this.fail(new Error(`Capture: ${data.message}`)); };
    this.capture.onerror = event => this.fail(new Error(event.message || 'The capture worker failed.'));
  }
  /** Start every worker; rejects on the first error or after a timeout. */
  start() {
    return new Promise((resolve, reject) => {
      const timeout = setTimeout(() => reject(new Error('The WASM worker did not start. Check the build and browser console.')), START_TIMEOUT_MS);
      this.startFailed = error => { clearTimeout(timeout); reject(error); };
      const ports = this.views.map(() => new MessageChannel());
      const views = this.views.map(({ panel }, i) => ({ width: panel.current.width, height: panel.current.height, port: ports[i].port1 }));
      this.capture.postMessage({ type: 'init', views }, ports.map(p => p.port1));
      compiledModule()
        .then(wasmModule => Promise.all(this.views.map((view, i) => view.init(ports[i].port2, wasmModule))))
        .then(() => {
          clearTimeout(timeout);
          this.startFailed = null;
          resolve();
        }, error => this.fail(error));
    });
  }
  /**
   * The newest tick the views can show with what has been captured: the last one, or with a
   * frame of delay one that is `delayTicks` behind it and that every such view has a later frame to,
   * or, once the source has ended, as far as `drain` says.
   */
  get settled() {
    const last = this.captured.at(-1)?.tick ?? -1;
    if (!this.delayTicks) return last;
    const followed = Math.min(last - this.delayTicks, ...this.newest.filter((_, i) => this.views[i].delayed).map(tick => tick - 1));
    return this.drainedTo === null ? followed : Math.max(followed, Math.min(last, this.drainedTo));
  }
  /**
   * The source has no picture after the last one sent: the views show what their encoders hold back and
   * what is on its way over a link, as far as the capture of `tick`; what comes after the last capture's
   * time only without `tick`. Nothing can be sent afterwards.
   */
  drain(tick = Infinity) {
    const first = this.drainedTo === null;
    this.drainedTo = tick;
    if (first) {
      const views = this.views.flatMap((view, i) => (view.runsOn ? [i] : []));
      this.handedOver.then(() => { if (!this.closed) this.capture.postMessage({ type: 'end', views }); });
    }
    this.release();
    this.releaseLate();
  }
  /** Whether the source has ended (`drain`). */
  get draining() { return this.drainedTo !== null; }
  /** The capture the views show once those in flight are done, `{ tick, coding }`, or null before the first. */
  get showing() {
    const { settled } = this;
    return this.captured.findLast(capture => capture.tick <= settled) ?? null;
  }
  /** Whether the queue is full: the page should not capture until a frame completes. */
  get full() {
    // Captures a frame of delay holds back need the next one: they do not count.
    const { settled } = this;
    let waiting = 0;
    for (const { tick } of this.inFlight.values()) waiting += tick <= settled;
    return waiting >= MAX_FRAMES_IN_FLIGHT;
  }
  /** Whether no capture is in flight and, at the source's end, no picture is still to come (every view has shown every frame sent). */
  get idle() { return this.inFlight.size === 0 && (!this.draining || this.views.every(view => !view.runsOn || (view.ended && !view.late.length))); }
  /** Whether some view's decoder is not on the module analysis now wants. */
  get decodersStale() { return this.views.some(view => view.analysing !== view.analysisWanted); }
  /** Whether every view can switch its decoder in place (`switchDecoders`). */
  get canSwitchDecoders() { return this.views.every(view => view.replayable); }
  /**
   * Put every view whose decoder is on the wrong module (analysis switched) on
   * the right one, without restarting: see the file comment. Call only when
   * `idle`. Resolves to each view's re-decoded result (or null: not switched,
   * or nothing shown yet).
   */
  async switchDecoders() {
    const wasmModule = await compiledModule();
    return Promise.all(this.views.map(view => (view.analysing === view.analysisWanted ? null : view.switchDecoder(wasmModule))));
  }
  /** Which views code `tick`. */
  coding(tick) { return this.views.map(view => view.codes(tick)); }
  /**
   * Send the pictures of `tick` to the views that code it (`coding`): `shots`
   * holds one per source, `{ picture, width, height, views }` (capture.js
   * `snapshot`, its size, the view indices it is for). The capture worker takes
   * them over and closes them.
   */
  send(tick, shots, coding) {
    const id = ++this.nextId;
    this.inFlight.set(id, { tick, coding, results: this.views.map(() => null) });
    this.newest = this.newest.map((newest, i) => (coding[i] ? tick : newest));
    this.captured.push({ tick, coding });
    this.captured = this.captured.slice(Math.max(0, this.captured.indexOf(this.showing)));
    // A view without delay may have shown its part already: the delay is up now.
    if (this.delayTicks) this.release();
    // Each frame names the format the view's renderer draws, which changes if a GL context is lost.
    const displays = this.views.map(({ panel }) => panel.renderer.format);
    this.handedOver = Promise.all(shots.map(shot => shot.picture)).then(pictures => {
      if (this.closed) { for (const picture of pictures) picture.close(); return; }
      const sources = shots.map((shot, i) => ({ picture: pictures[i], sourceWidth: shot.width, sourceHeight: shot.height, views: shot.views }));
      this.capture.postMessage({ type: 'frame', id, timestamp: tickMs(tick), sources, displays, coding }, pictures);
    }).catch(error => this.fail(error));
  }
  requestKeyframes() { for (const view of this.views) view.requestKeyframe(); }
  /** Apply view `index`'s current rate settings from its next frame on. */
  updateRate(index) { this.views[index].updateRate(); }
  /** Apply view `index`'s current network settings (its RTP link) from its next capture on. */
  updateNetwork(index) { this.views[index].updateNetwork(); }
  /** Give view `index`'s decode worker back a displayed pixel buffer. */
  recycle(index, buffer) { this.views[index].decoder.postMessage({ type: 'recycle', buffer }, [buffer]); }
  terminate() {
    this.closed = true;
    this.capture.terminate();
    for (const view of this.views) view.terminate();
  }
  receive(view, data) {
    if (this.closed) return;
    if (data.type === 'error') {
      view.panel.element.classList.add('error');
      this.fail(new Error(`Version ${view.panel.letter}: ${data.message}`));
    } else if (data.type === 'ms-ssim') {
      view.panel.scoredMsSsim(data);
    } else if (data.type === 'decoder-connected') {
      view.decoderConnected();
    } else if (data.type === 'late' || data.type === 'ended') {
      if (data.type === 'ended') view.ended = true; else view.late.push(data);
      this.releaseLate();
    } else if (data.type === 'frame') {
      const frame = this.inFlight.get(data.id);
      if (!frame) return;
      if (!data.held) view.retain(data);
      frame.results[this.views.indexOf(view)] = data;
      this.release();
    }
  }
  /**
   * Hand every leading capture all its coding views have decoded to `onFrame`, in
   * capture order, with each view's source pixels (which its decode worker returns)
   * as its original; none for frame 0 held at start-up.
   */
  release() {
    const { settled } = this;
    for (const [id, frame] of this.inFlight) {
      if (frame.tick > settled) return;
      if (frame.coding.some((coding, i) => coding && !frame.results[i])) return;
      this.inFlight.delete(id);
      const originals = frame.results.map((result, i) => this.originalOf(result, i));
      this.onFrame(frame.results, originals, frame.tick);
      if (this.closed) return;
    }
    this.releaseLate();
  }
  /** The source picture that came back with view `index`'s `result`, or null. */
  originalOf(result, index) {
    const { width, height } = this.views[index].panel.current;
    return result?.source ? new SourcePicture(new Uint8Array(result.source), width, height, result.colour) : null;
  }
  /** Hand over what came after the source's end, once every capture is shown and the views may go past the last (`drain`). */
  releaseLate() {
    if (this.closed || this.drainedTo !== Infinity || this.inFlight.size) return;
    for (const [i, view] of this.views.entries()) {
      while (view.late.length) {
        const result = view.late.shift();
        this.onLate(i, result, this.originalOf(result, i), this.newest[i]);
        if (this.closed) return;
      }
    }
    if (this.idle) this.onDrained();
  }
  fail(error) {
    if (this.closed) return;
    if (this.startFailed) this.startFailed(error);
    else this.onError(error);
  }
}
