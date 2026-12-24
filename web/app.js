// The comparison page: the source (sample clip, test scene, webcam or file),
// two views (panel.js), the capture loop on the shared source timeline
// (timeline.js, capture.js), and pause, frame stepping and the session line.
//
// The comparison always runs: it starts on page open and restarts by itself,
// RESTART_DELAY_MS after the last of a burst of changes, whenever the source
// or a view's setting changes (rate changes apply live, without a restart).
// Each start supersedes the one before (`generation`), so a burst of changes
// under load ends in one comparison with the final settings.
//
// Each view codes the ticks of its own frame rate and is given the source drawn
// at its own resolution. Sample clips, files the browser can decode frame by
// frame and the test scene are exact sources (exact-source.js): the page asks
// for every tick a view codes, in order, as fast as the pipeline takes them, and
// the clip's time runs slower than real time when it cannot keep up; nothing is
// skipped, so pictures, streams and numbers do not depend on the machine. The
// webcam (and a file the browser can only play) is sampled live on the timeline
// (capture.js). Pause stops on the next tick every view codes, and Step moves to
// the next such tick, so paused views always show the same source instant.
//
// Stepping and seeking (exact sources): a step forward, or a jump, codes every
// tick up to its target as fast as the pipeline takes them and pauses there
// (`seekTo`), so the pictures are those playing would show. A step back restarts
// the comparison and codes the stream again from its start up to the target, as
// the encoders' state there (references, rate control) can only be rebuilt that
// way; a looping clip's target is taken in its first loop (the same source
// picture, fewer frames to code). A restart while paused (a setting changed, a
// step back) returns to the paused instant the same way and stays paused. A
// webcam, or a file sampled while it plays, steps forward only, and a restart
// while paused pauses on its first frame. Keyboard shortcuts: shortcuts.js.
//
// Switching analysis on or off while comparing keeps the session: captures
// wait until none is in flight, the views' decoders move to the other module
// and decode the picture on screen again (pipeline.js `switchDecoders`), and a
// paused comparison stays paused on that instant while a playing one continues
// from it.
import { Panel } from './panel.js';
import { Comparison } from './pipeline.js';
import { ViewZoom } from './view-zoom.js';
import { Layout } from './layout.js';
import { PictureMirror } from './mirror.js';
import { OPENING_STREAM, SHOWCASES } from './showcases.js';
import { AnalysisController } from './analysis-view.js';
import { FrameSource } from './capture.js';
import { ViewSources } from './exact-source.js';
import { CLIPS, CLIP_GROUPS, DEFAULT_CLIP, clipById, clipUrl } from './clips.js';
import { DEFAULT_SCENE, SCENES, sceneById } from './scene.js';
import { SOURCE_FPS, commonStep, commonTickFrom, tickAt, tickMs } from './timeline.js';
import { JUMP_FRAMES, SHORTCUTS, shortcutFor, shortcutHelp } from './shortcuts.js';
import { matchingSettings } from './view-settings.js';
import { parseDemoQuery, parseSceneQuery } from './deep-link.js';
import { trace, traceTail } from './trace.js';
import { buildReport, clipSeconds, formatReport, sha256 } from './debug-report.js';
import { download } from './streams.js';
import { BUILD, SIMD128, compiledModule } from './wasm.js';
import { SpeedHint } from './speed-hint.js';

// The codec module (the largest download) starts downloading and compiling now,
// beside the stream list, the clip and the stream, not after them (wasm.js keeps
// the one compile; a failure is retried at the start, which reports it).
compiledModule().catch(() => {});
const $ = selector => document.querySelector(selector);
const pauseButton = $('#pause'), stepButton = $('#step'), stepBackButton = $('#step-back'), keysButton = $('#keys');
/** Enable or disable the step buttons; a step back only on an exact source (a live one cannot rewind). */
function setStepDisabled(disabled) {
  stepButton.disabled = disabled;
  stepBackButton.disabled = disabled || !exact;
}
const video = $('#input-video'), notice = $('#notice');
// The scalar module (wasm.js) works everywhere but is much slower: say why the page is slow.
$('#build-note').hidden = SIMD128;
// A change restarts the comparison this long after the last change of a burst.
const RESTART_DELAY_MS = 300;
// The opening comparison: x264 medium in A, B matched to it live (showcases.js OPENING_STREAM).
// `?views=live` opens instead on two live views at the panels' defaults (H.264
// and AV1, 854x480, 15 fps, 300 kbps) on DEFAULT_CLIP: the page tests that
// measure live encoders start there.
const LIVE_VIEWS = new URLSearchParams(location.search).get('views') === 'live';
// How long to wait for a video that is not ready to show a frame (ms).
const NOT_READY_RETRY_MS = 100;
// Delivery within this fraction of the target frame rate counts as keeping up.
const KEEPING_UP = 0.95;
// Delivery under this fraction of the slowest stage's own rate is not that stage's limit.
const STAGE_BOUND = 0.8;
// Why a step back does nothing on a source sampled live.
const NO_REWIND = 'Stepping back needs a sample clip, the test scene or a file this browser reads frame by frame: a webcam, or a file sampled while it plays, steps forward only.';
// Said of a clip or file the browser cannot decode frame by frame (exact-source.js), so it is sampled while it plays.
const APPROXIMATE = 'sampled while it plays (this browser cannot read it frame by frame): numbers approximate';
// The test scene drawn when the source is the scene (scene.js SCENES id).
let sceneId = DEFAULT_SCENE;
let kind = 'clip', clip = DEFAULT_CLIP, file = null, fileUrl = null, loadedSource = null, camera = null;
let running = false, preparing = false, generation = 0, comparison = null, timer = 0, restartTimer = 0;
let delivered = 0;
let pendingRateChange = false;
// A change has scheduled a restart that has not begun yet (restartTimer).
let restartPending = false;
// The comparison stopped (video ended, failure, hidden tab): the Pause button restarts it.
let ended = false;
// `pausing`: Pause was pressed; the views stop at the next tick they all code.
let paused = false, pausing = false, pausedAt = 0, stepping = false;
// `seekTo` (a tick, or null): the comparison codes every tick up to it unpaced, then
// pauses there. `pendingSeek`: the tick the scheduled restart seeks to (a step back).
let seekTo = null, pendingSeek = null;
let nextDeadline = 0, firstDeliveredAt = 0, lastTick = -1;
// Analysis was switched while comparing: no captures until the decoders have
// moved to the other module (`switchDecoders`); `switchBusy` while they move.
let switchWanted = false, switchBusy = false;
const frames = new FrameSource(video, error => { if (running || preparing) fail(error); });
// The exact sources of the current clip, file or scene (exact-source.js
// ViewSources: a clip's rendition for each view's height; null: sampled live),
// the identity they were opened for, and whether the pump is fetching pictures.
let exact = null, exactFor = null, pumping = false;
// Exact sources: the wall time of tick 0, so the clip never runs faster than real
// time; moved later whenever the pipeline falls behind, so it never catches up in a burst.
let clockOrigin = 0;
// Capture follows the source: a staged frame on a tick some view codes is captured
// as soon as it is presented (capture.js), not on the next timer tick.
frames.wanted = tick => !comparison || comparison.coding(tick).some(Boolean);
frames.onCandidate = () => { if (running && !paused) { nextDeadline = performance.now(); scheduleFrame(generation); } };
// `?display=cpu|webgl|webgl2` overrides the frame renderer's automatic choice (renderer.js), e.g. to compare the paths.
const display = new URLSearchParams(location.search).get('display') || 'auto';
const clipTitle = id => clipById(id).title;
const panels = ['A', 'B'].map((letter, i) => {
  const panel = new Panel(letter, i ? 'av1' : 'h264', $('#versions'), {
    changed: change => settingsChanged(change, panel),
    onMatch: entry => matchOther(panel, entry),
    clipTitle,
  }, display);
  return panel;
});
// B's metrics say how it compares with A's (deltas.js).
panels[1].compareTo = panels[0];
const speedHint = new SpeedHint($('#speed-hint'), applyLighter);
// Zoom and pan shared by both views (view-zoom.js); the analysis layers draw through it.
const zoom = new ViewZoom(panels, { onChange: () => analysis.zoomChanged(), onTap: (panel, event) => analysis.tapped(panel, event) });
// Each view can show the other's picture over its own (mirror.js): the A/B flip and the wipe.
const mirrors = panels.map(panel => new PictureMirror(panel));
// The A/B flip: null, or the letter both views show ('A' or 'B'); `flipKey`: the key held and when it went down.
let flip = null, flipKey = null;
/** A key press shorter than this (ms) keeps the flip on until the next tap; a longer one is a hold. */
const FLIP_TAP_MS = 250;
/** Show the flip, else the wipe (B over A right of the divider), else each view's own picture. */
function showMirrors() {
  const [a, b] = panels, [onA, onB] = mirrors;
  if (flip === 'A') { onB.show(a, { label: 'Showing A' }); onA.hide(); return; }
  if (flip === 'B') { onA.show(b, { label: 'Showing B' }); onB.hide(); return; }
  onB.hide();
  // The layout's class, not `layout`: the Layout calls this while it is being made.
  if ($('#versions').classList.contains('layout-wipe')) onA.show(b, { wipe: true, label: 'B' }); else onA.hide();
}
/** A 1 or 2 key went down: flip to that letter (a second tap of a kept flip ends it). */
function flipDown(letter, event) {
  if (event.repeat) return;
  flipKey = { letter, at: performance.now(), kept: flip === letter };
  flip = letter; showMirrors();
}
/** The flip key came up: a hold ends; a tap keeps the flip, or ends one already kept. */
function flipUp(event) {
  const letter = { 1: 'A', 2: 'B' }[event.key];
  if (!flipKey || letter !== flipKey.letter) return;
  const tap = performance.now() - flipKey.at < FLIP_TAP_MS;
  if (!tap || flipKey.kept) flip = null;
  flipKey = null; showMirrors();
}
const layout = new Layout($('#layout'), $('#versions'), () => { zoom.show(); showMirrors(); });
// Coding-tool overlays and statistics (analysis-view.js); off until switched on.
const analysis = new AnalysisController($('#analysis-toggle'), $('#analysis'), $('#versions'), panels, {
  onEnabled: () => analysisSwitched(), zoom,
});

// What tools/web/build.sh wrote about the module build (version, commit, profile), for the page's version line and the debug report.
const buildInfo = fetch(new URL('./pkg/build.json', import.meta.url)).then(response => (response.ok ? response.json() : {})).catch(() => ({}));
buildInfo.then(({ version }) => { if (version) $('#build-version').textContent = `· nanocodec ${version}`; });
/** The page's whole state as a debug report (debug-report.js), downloaded as Markdown; `includeStreams`: embed the coded streams. */
async function downloadReport(includeStreams) {
  const build = await buildInfo;
  const loopLength = exact?.loopLength ?? frames.loopLength;
  const text = selector => $(selector).textContent;
  const report = await buildReport({
    build: { version: build.version ?? 'unknown', commit: build.commit ?? 'unknown', dirty: Boolean(build.dirty), profile: build.profile ?? 'unknown',
      module: BUILD.name },
    page: { url: location.href, time: new Date().toISOString(), userAgent: navigator.userAgent, hardwareConcurrency: navigator.hardwareConcurrency },
    source: await sourceState(loopLength),
    state: { playback: paused ? 'paused' : running ? 'playing' : preparing ? 'starting' : 'stopped', tick: shownTick(),
      clipSeconds: clipSeconds(shownTick(), loopLength), loop: Number.isFinite(loopLength) ? Math.floor(shownTick() / loopLength) : 0,
      session: text('#session-stats'), runtime: text('#runtime-label'), notice: notice.hidden ? null : notice.textContent,
      viewNote: $('#view-note').hidden ? null : text('#view-note'), pipeline: comparison && delivered ? pipelineState() : null,
      delivered, analysis: analysis.debugState(), layout: layout.value, zoom: zoom.debugState() },
    events: traceTail(),
  }, panels.map(panel => panel.debugState()), { includeStreams });
  download(new Blob([formatReport(report)], { type: 'text/markdown' }), `nanocodec-debug-${report.page.time.replace(/[:.]/g, '-')}.md`);
}
/** A decoded clip's container facts (clip-source.js), for the debug report. */
const containerFacts = source => source && { codec: source.config.codec, width: source.config.codedWidth, height: source.config.codedHeight,
  frames: source.frameCount, fps: source.fps, timescale: source.timescale };
/**
 * The source for the debug report: what it is, the hash of each file the views
 * code (a clip's rendition per view, exact-source.js), and whether replay can regenerate it.
 */
async function sourceState(loopLength) {
  const base = { kind, path: kind === 'camera' ? 'webcam, sampled live' : exact ? 'exact: decoded frame by frame' : 'sampled while the video plays',
    loopLength: Number.isFinite(loopLength) ? loopLength : null };
  if (kind === 'clip') {
    const files = [...new Set(panels.map(panel => panel.current?.rendition).filter(Boolean))];
    const renditions = await Promise.all(files.map(async name => {
      const decoded = exact?.entries.find(entry => entry.url.endsWith(`/${name}`))?.source.clip;
      const bytes = decoded?.bytes ?? new Uint8Array(await (await fetch(`clips/${name}`)).arrayBuffer());
      return { file: name, sha256: await sha256(bytes), container: containerFacts(decoded) };
    }));
    return { ...base, clip: clip.id, fps: clip.fps, renditions, reproducible: true };
  }
  if (kind === 'file') {
    const decoded = exact?.entries[0].source.clip;
    return { ...base, file: file?.name ?? null, size: file?.size ?? null, type: file?.type ?? null, sha256: file ? await sha256(await file.arrayBuffer()) : null,
      fps: decoded?.fps ?? null, container: containerFacts(decoded), reproducible: false,
      reason: 'The original file is omitted. The report includes file metadata and any video you chose to embed.' };
  }
  const reason = kind === 'camera' ? 'Only reports with embedded streams include webcam video.'
    : 'the test scene is drawn by the browser; replay checks the statistics and any embedded streams';
  // A scene is named with its constants: its pixels follow from them and the tick (scene.js).
  const shown = sceneById(sceneId), background = shown.background?.();
  const scene = kind === 'scene' ? { scene: sceneId, sceneParams: shown.params, ...(background ? { sceneBackground: background } : {}) } : {};
  return { ...base, ...scene, fps: kind === 'scene' ? SOURCE_FPS : null, reproducible: false, reason };
}
function message(text = '') { notice.textContent = text; notice.hidden = !text; }
function setPauseButton(label, pressed) { pauseButton.textContent = label; pauseButton.setAttribute('aria-pressed', String(pressed)); }
/** The Pause button and the runtime label for a running comparison: seeking (it ends paused), paused or playing. */
function showPlayback() {
  const [label, pressed, runtime] = seekTo !== null ? ['Resume', true, 'Seeking…'] : paused ? ['Resume', true, 'Paused'] : ['Pause', false, 'Encoding + decoding live'];
  setPauseButton(label, pressed); $('#runtime-label').textContent = runtime;
}
/** The newest tick the views show, or will once the captures in flight are done: the last captured, or one frame of delay behind it (pipeline.js). */
const shownTick = () => (comparison?.delayTicks ? comparison.showing?.tick ?? -1 : lastTick);
/** The tick the comparison is held at, or heading for, while paused, stepping or seeking; null while it plays. */
function heldTick() {
  if (pendingSeek !== null) return pendingSeek;
  if (seekTo !== null) return seekTo;
  return paused || pausing ? Math.max(shownTick(), 0) : null;
}
/** The step of the ticks every view codes. */
const commonTickStep = () => commonStep(panels.map(p => p.current.step));
/**
 * The first instant every view can show paused: a live encoder looking ahead shows
 * its frame 0 only with its next frame (encode-worker.js), so with one, the second.
 */
const firstInstant = () => (panels.some(p => p.current.source === 'live') ? commonTickStep() : 0);
/**
 * Where a comparison restarted while held at `tick` pauses: on an exact source the
 * same source instant in the first loop (a loop length and the common step apart show
 * the same picture), on a tick every view codes; on a live source its first instant.
 */
function seekTarget(tick) {
  if (!exact) return firstInstant();
  const step = commonTickStep(), loop = exact.loopLength;
  const folded = Number.isFinite(loop) ? tick % commonStep([loop, step]) : tick;
  return Math.max(firstInstant(), folded - folded % step);
}
/**
 * End the comparison (its workers, and unless `keepSource` the camera and
 * video). A restart already scheduled still runs.
 */
function stop(keepSource = false) {
  ++generation; clearTimeout(timer);
  switchWanted = false; switchBusy = false;
  comparison?.terminate(); comparison = null; speedHint.clear();
  // The staged video pictures are released; a restart on a sampled source stages new ones.
  frames.release();
  running = false; preparing = false; paused = false; pausing = false; ended = false; seekTo = null;
  pauseButton.disabled = true; setPauseButton('Pause', false); setStepDisabled(true);
  $("#keyframe").disabled = true;
  document.body.classList.remove('running');
  $('#runtime-label').textContent = 'WASM encode + decode';
  if (!keepSource) {
    video.pause();
    if (camera) { for (const track of camera.getTracks()) track.stop(); camera = null; video.srcObject = null; }
  }
}
/** Stop capturing once the views have reached a common instant. */
function pause() {
  if (!running || paused || pausing) return;
  pausing = true; setPauseButton('Pausing…', true); trace('pause requested', lastTick);
}
function enterPause() {
  trace('paused', lastTick);
  pausing = false; paused = true; seekTo = null; pausedAt = performance.now(); clearTimeout(timer);
  if (!exact && kind !== 'scene') video.pause();
  showPlayback();
  setStepDisabled(!exact && !frames.canStep);
}
/** Play on: from the paused instant, or from where a seek has got to (a step back still to start is dropped). */
async function resume() {
  if (!running) return;
  pendingSeek = null;
  if (seekTo !== null) { seekTo = null; showPlayback(); return; }
  if (!paused) return;
  pauseButton.disabled = true; setStepDisabled(true);
  await play(pausedAt);
}
/** Play on from the instant on screen, held since `heldAt` (performance.now()). */
async function play(heldAt) {
  const token = generation;
  // At a sampled file's end the video element would start again from the beginning.
  if (sampledEnded()) {
    paused = false; pauseButton.disabled = false; setStepDisabled(false); showPlayback();
    sourceEnded();
    return;
  }
  try {
    if (!exact && kind !== 'scene') await video.play();
    if (token !== generation) return;
    const now = performance.now(), gap = now - heldAt;
    if (delivered) firstDeliveredAt += gap;
    // Wall-clock sources continue from the instant on screen.
    frames.started = now - tickMs(lastTick + 1);
    paused = false; nextDeadline = now;
    pauseButton.disabled = false; setStepDisabled(false); showPlayback();
    scheduleFrame(token);
  } catch (error) { if (token === generation) fail(error); }
}
/**
 * Analysis was switched on or off. A running comparison keeps going on the
 * same instant (see the file comment); a starting one restarts with the new
 * module, a stopped one waits for Start. A live view past its re-decode limit
 * (pipeline.js MAX_REPLAY_BYTES) cannot switch in place: the comparison restarts.
 */
function analysisSwitched() {
  if (!running) { settingsChanged('analysis'); return; }
  if (!comparison.canSwitchDecoders) { trace('analysis switch restarts: a view is past its re-decode limit'); settingsChanged('analysis'); return; }
  trace('analysis switch', analysis.enabled ? 'on' : 'off', paused ? 'paused' : 'playing');
  switchWanted = true;
  pauseButton.disabled = true; setStepDisabled(true);
  $('#runtime-label').textContent = 'Switching decoders…';
  switchDecodersWhenIdle();
}
/** Switch the decoders once nothing is in flight and no pause or step is under way (called again as those end). */
async function switchDecodersWhenIdle() {
  if (!switchWanted || switchBusy || pausing || stepping || !comparison.idle) return;
  const token = generation, playing = !paused, heldAt = performance.now();
  switchWanted = false; switchBusy = true;
  clearTimeout(timer);
  if (playing && !exact && kind !== 'scene') video.pause();
  try {
    const results = await comparison.switchDecoders();
    if (token !== generation) return;
    results.forEach((result, i) => {
      if (!result) return;
      const replaced = panels[i].redisplay(result);
      if (replaced) comparison.recycle(i, replaced);
    });
  } catch (error) { if (token === generation) fail(error); return; }
  switchBusy = false;
  // Switched again meanwhile: switch back before going on.
  switchWanted = comparison.decodersStale;
  if (switchWanted) { switchDecodersWhenIdle(); return; }
  if (playing) { await play(heldAt); return; }
  pauseButton.disabled = false; setStepDisabled(!exact && !frames.canStep);
  $('#runtime-label').textContent = 'Paused';
}
/**
 * Exact sources: send every tick a view codes, in order, while the pipeline has
 * room (a completed frame calls this again through scheduleFrame).
 *
 * One pump reads the sources at a time (a clip source decodes one request at a
 * time). A pump of a stopped comparison can still be waiting for a picture when
 * the next comparison starts, whose pump then returns at once: with nothing in
 * flight no completed frame would call it again, so the stale pump, once its
 * picture is in, starts the current comparison's pump.
 */
async function pump(token) {
  if (pumping) return;
  pumping = true;
  // A decoder switch (or pause) may begin while a picture is decoded: re-checked before sending.
  const mayCapture = () => token === generation && running && !paused && !((switchWanted || switchBusy) && !pausing);
  try {
    while (mayCapture() && !comparison.full) {
      const tick = nextCodedTick(lastTick);
      if (exact.ended(tick)) { sourceEnded(); return; }
      const due = clockOrigin + tickMs(tick), now = performance.now();
      // A seek runs unpaced: it only has to reach its tick.
      if (due > now && seekTo === null) { timer = setTimeout(() => pump(token), due - now); return; }
      clockOrigin = Math.max(clockOrigin, now - tickMs(tick + 1));
      const shots = await exact.pictures(tick, comparison.coding(tick), ...largestView());
      if (!mayCapture()) { closeShots(shots); return; }
      send(tick, shots);
    }
  } catch (error) { if (token === generation) fail(error); } finally {
    pumping = false;
    if (token !== generation) scheduleFrame(generation);
  }
}
/** The first tick after `after` that some view codes. */
function nextCodedTick(after) {
  let tick = after + 1;
  while (!comparison.coding(tick).some(Boolean)) ++tick;
  return tick;
}
/** Release pictures that will not be sent. */
function closeShots(shots) { for (const shot of shots) Promise.resolve(shot.picture).then(picture => picture.close(), () => {}); }
/** The largest view size, at which the scene is drawn. */
function largestView() {
  const largest = panels.map(p => p.current).reduce((a, b) => (b.width > a.width ? b : a));
  return [largest.width, largest.height];
}
/**
 * Move `frames` instants every view codes (negative: back), from where the comparison
 * is held or heading; the first press while it plays pauses it (see the file comment).
 */
function stepBy(frames) {
  if (!running || pausing || switchWanted || switchBusy) return;
  if (heldTick() === null) { pause(); return; }
  const target = commonTickFrom(heldTick(), panels.map(p => p.current.step), frames);
  if (exact) { seek(target); return; }
  if (frames < 0) { message(NO_REWIND); return; }
  stepLive(target);
}
/**
 * Show tick `target` paused, on an exact source. Ahead of the last tick sent, the
 * running comparison codes up to it; otherwise the comparison restarts and codes up
 * to it from the start (scheduled, so a burst of steps back restarts once).
 */
function seek(target) {
  target = Math.max(firstInstant(), target);
  const shown = shownTick();
  trace('seek', target, shown);
  if (pendingSeek === null && target > shown) {
    seekTo = target;
    if (paused) { paused = false; showPlayback(); scheduleFrame(generation); }
    return;
  }
  if (pendingSeek === null && paused && target === shown) return;
  pendingSeek = target;
  showPlayback(); $('#runtime-label').textContent = 'Seeking…';
  scheduleRestart('seek');
}
/** A live source (webcam, or a file sampled while it plays), paused: show tick `target`, ahead. */
async function stepLive(target) {
  if (!paused || stepping || comparison.full || !frames.canStep) return;
  const token = generation;
  stepping = true; setStepDisabled(true);
  try {
    // With a frame of delay the target shows only once a later frame is captured too.
    for (let before = -1; token === generation && shownTick() < target && lastTick > before;) {
      before = lastTick;
      const wanted = Math.max(target, lastTick + 1);
      if (comparison.draining || frames.ended(wanted)) { seekTo = target; paused = false; showPlayback(); sourceEnded(); break; }
      const next = await frames.advanceTo(wanted);
      if (token === generation) capture(next);
    }
  } catch (error) { if (token === generation) fail(error); }
  stepping = false;
  if (token === generation && paused && !switchWanted) setStepDisabled(false);
  switchDecodersWhenIdle();
}
/** Back to the source's start (paused: its first instant every view shows), else playing from it. */
function home() {
  if (!running) return;
  if (exact && heldTick() !== null) seek(firstInstant()); else scheduleRestart('home');
}
/** Space, K or the Pause button: play, pause, or start again once ended. */
function togglePlayback() {
  // While the decoders switch (analysis), as the Pause button is disabled meanwhile.
  if (switchWanted || switchBusy) return;
  if (ended) start(); else if (heldTick() !== null && !pausing) resume(); else pause();
}
function fail(error) {
  const detail = error instanceof Error ? error.message : String(error);
  trace('fail', detail, restartPending ? '(restart pending)' : '');
  // Settings changed after the failing comparison started: their restart is still
  // due, and it runs with the new settings.
  stop(true);
  if (restartPending) return;
  pendingSeek = null;
  showEnded('Restart');
  message(detail); $('#session-stats').textContent = 'Comparison stopped';
}
/** The comparison has stopped by itself: the Pause button, as `label`, starts it again. */
function showEnded(label) {
  ended = true; pauseButton.disabled = false; setPauseButton(label, false);
}
/** Whether a local file sampled as it plays has reached its end, or the comparison already has. */
const sampledEnded = () => kind === 'file' && !exact && (comparison.draining || video.ended);
/**
 * A local file has no more pictures. Its last ones are still to be shown, those in flight, those a frame of
 * delay holds back and those on their way over a link: the comparison ends once they are (it comes back here), or
 * holds on the last capture if that is the one sought, or a pause waits.
 */
function sourceEnded() {
  if (pausing || seekTo !== null) {
    comparison.drain(seekTo ?? lastTick);
    // A view failed on what was shown just now.
    if (!running) return;
    pauseIfReached();
    if (paused) return;
  }
  comparison.drain();
  if (running && comparison.idle) videoEnded();
}
/** A local file reached its end. */
function videoEnded() {
  stop(); pendingSeek = null; showEnded('Play again');
  $('#session-stats').textContent = `${delivered} frames compared · video ended`;
}
/** Start a new comparison RESTART_DELAY_MS after the last of a burst of calls (see the file comment). */
function scheduleRestart(reason) {
  trace('restart scheduled', reason);
  clearTimeout(restartTimer);
  restartPending = true;
  restartTimer = setTimeout(() => { restartPending = false; trace('restart', reason); start(); }, RESTART_DELAY_MS);
}
/** A panel's setting changed: rate changes apply live, a new stream may switch the clip, others restart. */
function settingsChanged(change, panel) {
  trace('settings', change ?? 'restart', panel?.letter, running ? 'running' : preparing ? 'starting' : 'stopped');
  // While paused a rate change restarts too, so the paused picture shows it (see the file comment).
  if (change === 'rate' && running && heldTick() === null) { pendingRateChange = true; describeViews(); return; }
  if (change === 'network') {
    // An RTP link's network settings apply live; with no link running they wait for the next start.
    if (!running || !panel.overRtp) return;
    panel.current = { ...panel.current, link: panel.networkSettings() };
    panel.intervene('network', lastTick, panel.current.link.network);
    comparison.updateNetwork(panels.indexOf(panel));
    describeViews();
    return;
  }
  if (change === 'reference' && panel.reference && (kind !== 'clip' || panel.reference.clip !== clip.id)) {
    clip = clipById(panel.reference.clip); clipPicker.value = clip.id;
    sourceChanged('clip'); return;
  }
  describeViews();
  scheduleRestart(change ?? 'settings');
}
/** "Match nanocodec to this stream": the other view becomes a live encode at the stream's settings. */
function matchOther(panel, entry) {
  const other = panels.find(p => p !== panel);
  other.match(matchingSettings(entry));
  settingsChanged('match', other);
}
/**
 * A lighter configuration from the speed note: view `index` takes the preset, or
 * every live view at its size takes the smaller size (the views stay comparable).
 * Either restarts the comparison, as changing the control does.
 */
function applyLighter(index, change) {
  const panel = panels[index];
  if (change.preset) { panel.preset.value = change.preset; panel.preset.dispatchEvent(new Event('change')); return; }
  const { width, height } = panel.current;
  for (const other of panels) {
    if (other.current.source !== 'live' || other.current.width !== width || other.current.height !== height) continue;
    other.resolution.value = `${change.width}x${change.height}`;
    other.resolution.dispatchEvent(new Event('change'));
  }
}
/** Say what is compared (the header sentence), and when the views' numbers are not directly comparable. */
function describeViews() {
  const source = { clip: `the clip ${clip.title}`, scene: `the test scene ${sceneById(sceneId).name}`, camera: 'your webcam', file: file?.name ?? 'a video file' }[kind];
  $('#summary').textContent = `Comparing ${panels[0].summary} in A with ${panels[1].summary} in B, on ${source}.`;
  const configs = panels.map(p => p.config()), notes = [];
  if (configs.some(c => c.entry?.encoder === 'x264-medium' && /--tune zerolatency( |$)/.test(c.entry.command))) {
    notes.push('This x264 stream uses zerolatency. The results charts also tune the x264 baseline for PSNR or SSIM. Matching targets can produce different actual bitrates.');
  }
  if ((configs[0].width !== configs[1].width || configs[0].height !== configs[1].height)) {
    notes.push('The views differ in resolution: each PSNR is against the source at that view’s own size, so the two are not directly comparable.');
  }
  if (configs[0].fps !== configs[1].fps) {
    notes.push('The views differ in frame rate: bitrate and timings are per view at its own rate; a lower rate holds each picture until its next frame.');
  }
  $('#view-note').textContent = notes.join(' ');
  $('#view-note').hidden = !notes.length;
}
async function metadata() {
  if (video.readyState >= 1) return;
  await new Promise((resolve, reject) => {
    const timeout = setTimeout(() => finish(new Error('The video did not load. Try a file supported by your browser.')), 15000);
    const loaded = () => finish();
    const failed = () => finish(new Error('Your browser could not open this video. Try an MP4 or WebM file.'));
    function finish(error) {
      clearTimeout(timeout); video.removeEventListener('loadedmetadata', loaded); video.removeEventListener('error', failed);
      if (error) reject(error); else resolve();
    }
    video.addEventListener('loadedmetadata', loaded, { once: true }); video.addEventListener('error', failed, { once: true });
  });
}
/** Each view's source: a clip's rendition for the view's height (clips.js clipUrl), the file, or the scene. */
function viewSourceUrls() {
  return panels.map(panel => (kind === 'clip' ? clipUrl(clip, panel.current.height) : kind === 'file' ? fileUrl : kind === 'scene' ? `scene:${sceneId}` : kind));
}
/** The exact sources for the current clip, file or scene, reused while they are the same (null: none). */
async function openExact(token) {
  const urls = viewSourceUrls(), identity = urls.join(' ');
  if (exactFor === identity) return exact;
  exact?.close(); exact = null; exactFor = null;
  const opened = kind === 'camera' ? null : await ViewSources.open(kind, urls, { fps: kind === 'clip' ? clip.fps : null, loops: kind === 'clip', scene: sceneId });
  // A newer start opened (or is opening) its own: this one's decoders are closed, not kept.
  if (token !== generation) { opened?.close(); return null; }
  exact = opened; exactFor = identity;
  return exact;
}
async function prepareSource(token) {
  if (kind === 'file' && file && loadedSource !== file) {
    if (fileUrl) URL.revokeObjectURL(fileUrl);
    fileUrl = URL.createObjectURL(file); loadedSource = null;
  }
  if (await openExact(token)) { video.pause(); return; }
  if (token !== generation) return;
  if (kind === 'scene') return;
  if (kind === 'camera') {
    if (!navigator.mediaDevices?.getUserMedia) throw new Error('Camera access requires HTTPS or localhost and a browser with camera support. You can still use the test scene or a video file.');
    if (!camera) {
      const stream = await navigator.mediaDevices.getUserMedia({ video: { width: { ideal: 1280 }, height: { ideal: 720 } }, audio: false });
      if (token !== generation) { stream.getTracks().forEach(t => t.stop()); return; }
      camera = stream; loadedSource = null; video.srcObject = stream;
      for (const track of stream.getTracks()) track.addEventListener('ended', () => { if (camera === stream) fail('The webcam disconnected or camera access was stopped.'); });
    }
  } else if (kind === 'clip') {
    // One playing video for every view: the tallest view's rendition. The URL is the
    // source identity: a size change that picks another variant reloads.
    const url = clipUrl(clip, Math.max(...panels.map(p => p.current.height)));
    loadVideo(url, url);
  } else {
    if (!file) throw new Error('Choose a video file first.');
    loadVideo(file, fileUrl);
    // Stepped to its end, the element itself has not ended.
    if (video.ended || frames.ended(tickAt(video.currentTime * 1000) + 1)) video.currentTime = 0;
  }
  await metadata();
  if (token !== generation) return;
  // A pre-encoded stream starts at the clip's first frame, like the stream itself.
  if (panels.some(p => p.current.entry)) video.currentTime = 0;
  try { await video.play(); } catch (error) {
    // Muted inline video may autoplay, but a browser can still refuse until the user interacts.
    if (error.name === 'NotAllowedError') throw new Error('The browser blocked automatic playback. Press Restart to play the video.');
    throw error;
  }
}
// Sample clips loop so the comparison keeps running; local files stop at their end.
function loadVideo(source, url) {
  if (loadedSource === source) return;
  loadedSource = source; video.srcObject = null; video.loop = kind === 'clip'; video.src = url; video.load();
}
/** Pre-encoded streams play only on their own sample clip. */
function checkReferences() {
  for (const panel of panels) {
    if (!panel.preEncoded) continue;
    if (kind === 'clip' && panel.followClip(clip.id)) continue;
    panel.goLive();
    message(`Version ${panel.letter} is live again: pre-encoded streams exist only for some sample clips${kind === 'clip' ? ', not this one' : ''}.`);
    describeViews();
  }
}
async function start() {
  clearTimeout(restartTimer); restartPending = false;
  // A comparison held (paused, stepping, seeking) stays held: the new one seeks back to that tick.
  const held = heldTick(); pendingSeek = null;
  stop(true); const token = generation;
  seekTo = held;
  if (document.hidden) { trace('start deferred: the tab is hidden'); return; }
  if (kind === 'file' && !file) { $('#session-stats').textContent = 'Choose a video file to compare'; return; }
  trace('start', token, panels.map(p => `${p.letter}:${p.reference?.id ?? p.config().codec ?? p.config().source}`).join(' '));
  preparing = true; message(); $('#session-stats').textContent = 'Loading codec workers…';
  checkReferences();
  for (const panel of panels) { panel.reset(panel.config()); panel.analysis.reset(); }
  describeViews();
  try {
    // The source (a clip's file) and the pre-encoded streams load side by side.
    await Promise.all([prepareSource(token), ...panels.map(panel => panel.prepare())]);
    if (token !== generation) return;
    if (!exact) frames.reset(kind, kind === 'clip' ? clip.fps : SOURCE_FPS, sceneId);
    const loopLength = (exact ?? frames).loopLength;
    for (const panel of panels) {
      if (panel.current.entry && panel.stream.loopTicks !== loopLength) {
        throw new Error(`Version ${panel.letter}: the stream was made for a ${panel.stream.loopTicks}-tick loop, the clip has ${loopLength}`);
      }
    }
    // Sampled live (webcam, or a file read while it plays): frames may be skipped,
    // so each carries its capture time to the encoder (encode-worker.js).
    // The clip file each view codes (and is scored against): its own height's rendition on
    // the exact path, the playing video's otherwise.
    const renditions = exact ? viewSourceUrls() : panels.map(() => clipUrl(clip, Math.max(...panels.map(p => p.current.height))));
    panels.forEach((panel, i) => {
      panel.current = { ...panel.current, timed: !exact, rendition: kind === 'clip' ? renditions[i].split('/').pop() : null,
        sourceKbps: kind === 'clip' && exact ? exact.sourceKbps(i) : null };
      // "On clip start" keys where the clip loops (panel.js `atLoop`, encode-worker.js).
      if (kind === 'clip' && Number.isFinite(loopLength)) panel.current = panel.atLoop(panel.current, loopLength);
    });
    comparison = new Comparison(panels, {
      onFrame: (results, originals, tick) => finishFrame(token, results, originals, tick),
      onLate: (i, result, original, tick) => { try { showResult(i, result, original, tick); } catch (error) { fail(error); } },
      onDrained: () => scheduleFrame(token),
      onError: error => { if (token === generation) fail(error); },
    });
    await comparison.start();
    if (token !== generation) return;
    pendingRateChange = false;
    // The step buttons work while playing too: the first press pauses (as → does).
    $("#keyframe").disabled = false; pauseButton.disabled = false; setStepDisabled(false);
    running = true; preparing = false; delivered = 0; firstDeliveredAt = 0; lastTick = -1; nextDeadline = clockOrigin = performance.now();
    if (seekTo !== null) { seekTo = seekTarget(seekTo); trace('seek', seekTo, 'after restart'); }
    document.body.classList.add('running'); showPlayback();
    scheduleFrame(token);
  } catch (error) { if (token === generation) fail(error); }
}
// Captures follow the source timeline. While the pipeline is full none is
// scheduled: the next frame completing calls this again, so a slow pipeline
// skips ticks rather than queueing frames (pipeline.js).
function scheduleFrame(token) {
  clearTimeout(timer);
  // A decoder switch waits for the frames in flight; a pause under way still reaches its instant.
  if (token !== generation || !running || paused || comparison.full || ((switchWanted || switchBusy) && !pausing)) return;
  if (exact) { pump(token); return; }
  timer = setTimeout(() => sendFrame(token), Math.max(0, nextDeadline - performance.now()));
}
function sendFrame(token) {
  try { captureNext(token); } catch (error) { if (token === generation) fail(error); }
}
function captureNext(token) {
  if (token !== generation || !running || paused || ((switchWanted || switchBusy) && !pausing)) return;
  if (kind !== 'scene' && video.readyState < 2) { nextDeadline = performance.now() + NOT_READY_RETRY_MS; scheduleFrame(token); return; }
  if (sampledEnded()) { sourceEnded(); return; }
  nextDeadline = Math.max(nextDeadline + 1000 / SOURCE_FPS, performance.now());
  const tick = frames.nextTick(lastTick);
  if (tick !== null) capture(tick);
  scheduleFrame(token);
}
/** Capture `tick` for every view that codes it; the capture worker converts it for each view's size. */
function capture(tick) {
  const coding = comparison.coding(tick);
  if (!coding.some(Boolean)) { lastTick = tick; return; }
  const shot = frames.capture(tick, ...largestView());
  // No frame yet (a source or webcam just starting): try again on the next tick.
  if (shot) send(tick, [{ ...shot, views: coding.flatMap((c, i) => (c ? [i] : [])) }], coding);
}
/** Send the views that code `tick` their pictures (`shots`: one per source, each with the `views` it is for). */
function send(tick, shots, coding = comparison.coding(tick)) {
  lastTick = tick;
  panels.forEach((panel, i) => { if (coding[i]) panel.sent(tick); });
  if (pendingRateChange) {
    panels.forEach((panel, i) => {
      if (panel.current.source !== 'live') return;
      // Only the rate changes here: other settings restart the comparison.
      panel.current = { ...panel.current, ...panel.rateSettings() }; panel.history = [];
      panel.intervene('rate', tick, panel.rateSettings());
      comparison.updateRate(i);
    });
    pendingRateChange = false;
  }
  comparison.send(tick, shots, coding);
  pauseIfReached();
}
/** Pause, if a pause or a seek waits for it, on an instant every view codes: the one they show with what has been captured. */
function pauseIfReached() {
  const { showing } = comparison;
  if (showing?.coding.every(Boolean) && (pausing || (seekTo !== null && showing.tick >= seekTo))) enterPause();
}
/** Show view `i`'s decoded result on `tick`; one held back (start-up lookahead, or nothing received yet) is shown with the next. */
function showResult(i, result, original, tick) {
  const panel = panels[i];
  if (result.held) { panel.heldBack(result); return; }
  const replaced = panel.frame(result, original, tick);
  if (replaced) comparison.recycle(i, replaced);
  zoom.frameShown(panel);
}
/** Every view that codes `tick` decoded it: show them and update the session line. */
function finishFrame(token, results, originals, tick) {
  try {
    // A view that does not code this tick keeps its picture.
    results.forEach((result, i) => { if (result) showResult(i, result, originals[i], tick); });
  }
  catch (error) { fail(error); return; }
  switchDecodersWhenIdle();
  // Delivery is counted in frames of the faster view, the rate the page aims for.
  const fastest = panels.reduce((a, b) => (b.current.fps > a.current.fps ? b : a));
  if (!results[panels.indexOf(fastest)]) { scheduleFrame(token); return; }
  ++delivered;
  const now = paused ? pausedAt : performance.now();
  if (delivered === 1) firstDeliveredAt = now;
  const deliveryRate = delivered > 1 ? (delivered - 1) * 1000 / Math.max(now - firstDeliveredAt, 1) : 0;
  const session = $('#session-stats');
  session.textContent = `${delivered} frames compared · ${deliveryRate.toFixed(1)} fps${exact ? pace(deliveryRate) : limit(deliveryRate)}${
    exact || kind === 'camera' ? '' : ` · ${APPROXIMATE}`}`;
  // The full line too: a wide screen shows it on one line, cut short where it is long (styles.css).
  session.title = deliveryRate ? `${session.textContent}\n${stageLine(deliveryRate)}` : session.textContent;
  speedHint.update(panels.map(panel => ({ letter: panel.letter, config: panel.current, encodeMs: panel.stageTimes().encode, frames: panel.count })),
    Boolean(exact));
  scheduleFrame(token);
}
/**
 * Each view's workers and their mean ms per frame (encode; decode, or an
 * Original view's placing of the source, with PSNR and display hand-off).
 */
function stages() {
  return panels.flatMap(panel => {
    const { encode, decode } = panel.stageTimes();
    const shown = panel.current.source === 'original' ? 'original' : 'decode';
    return [{ name: `encode ${panel.letter}`, ms: encode }, { name: `${shown} ${panel.letter}`, ms: decode }].filter(s => s.ms !== null);
  });
}
/** The busiest stage, which sets the delivered rate once it falls below the fastest view's frame rate. */
const slowestStage = () => stages().reduce((a, b) => (b.ms > a.ms ? b : a));
const targetFps = () => Math.max(...panels.map(p => p.current.fps));
/**
 * Exact sources: how fast the clip's time runs, said only below real time.
 * Nothing is skipped then, so the pictures and numbers are those of a machine that keeps up.
 */
function pace(deliveryRate) {
  const speed = deliveryRate / targetFps();
  return deliveryRate && speed < KEEPING_UP ? ` · running at ${speed.toFixed(2)}× real time, so no frame is skipped` : '';
}
/** Live sources: said only when this machine delivers fewer frames than the views code. */
function limit(deliveryRate) {
  return deliveryRate && deliveryRate < KEEPING_UP * targetFps() ? ` · below ${targetFps()} fps: frames are skipped` : '';
}
/** The detail behind the session line (its tooltip, and the debug report): which worker limits delivery. */
function stageLine(deliveryRate) {
  const slowest = slowestStage(), stage = `${slowest.name} (${slowest.ms.toFixed(0)} ms)`;
  if (deliveryRate >= KEEPING_UP * targetFps()) return `Keeping up · slowest ${stage}`;
  // Stages overlap (pipeline.js), so the slowest one allows 1000 / ms frames per
  // second; well below that, the views wait for source frames (capture takes every
  // presented frame on a coded tick, capture.js), e.g. a browser dropping frames.
  if (!exact && deliveryRate < STAGE_BOUND * 1000 / slowest.ms) return `Waiting for source frames · slowest stage ${stage}`;
  return `Limited by ${stage}`;
}
/** The pipeline's speed for the debug report. */
function pipelineState() {
  const now = paused ? pausedAt : performance.now();
  const deliveryRate = delivered > 1 ? (delivered - 1) * 1000 / Math.max(now - firstDeliveredAt, 1) : 0;
  return { deliveredFps: deliveryRate, targetFps: targetFps(), stages: stages(), summary: deliveryRate ? stageLine(deliveryRate) : null };
}
/**
 * The source changed (or the clip): stop at once, and restart on it (a video file once one is
 * chosen). `now`: start at once instead of after RESTART_DELAY_MS (the page's opening: no burst to wait out).
 */
function sourceChanged(next, now = false) {
  // A held comparison stays paused, on the new source's first frame.
  const held = heldTick() !== null;
  stop(); kind = next; message();
  pendingSeek = held ? 0 : null;
  // Reference streams exist for the sample clips only.
  for (const panel of panels) panel.setClip(kind === 'clip' ? clip.id : null);
  for (const panel of panels) panel.setSourceKind(kind);
  exact?.close(); exact = null; exactFor = null;
  for (const button of document.querySelectorAll('[data-source]')) { const selected = button.dataset.source === kind; button.classList.toggle('selected', selected); button.setAttribute('aria-pressed', String(selected)); }
  const speed = clip.speed ? ` · plays ${clip.speed.toFixed(2)}× real time (retimed to 30 fps)` : '';
  const scene = sceneById(sceneId);
  const names = { clip: `${clip.film} · ${clip.title}${speed}`, scene: `${scene.name} · ${scene.tip}`, camera: 'Webcam', file: file?.name || 'Choose a local video file' };
  $('#source-name').textContent = names[kind]; $('#source-name').title = names[kind];
  // Only the chosen source's picker shows; each keeps its choice while hidden, and keeps its
  // space (styles.css .clip-choice), so the views do not move.
  for (const [element, shown] of [[clipPicker, kind === 'clip'], [scenePicker, kind === 'scene'], [clipCredit, kind === 'clip']]) {
    element.classList.toggle('unchosen', !shown); element.inert = !shown;
  }
  scenePicker.title = scene.tip;
  clipCredit.textContent = clip.credit; clipCredit.title = clip.notice ?? '';
  $('#session-stats').textContent = 'Starting…';
  describeViews();
  if (now) start(); else scheduleRestart(`source ${kind}`);
}
// Video file: the comparison changes only once a file is chosen (cancelling the picker keeps the
// current one), unless a file was chosen before, which plays again while the picker is open.
for (const button of document.querySelectorAll('[data-source]')) button.addEventListener('click', () => {
  if (button.dataset.source !== 'file') { sourceChanged(button.dataset.source); return; }
  if (file && kind !== 'file') sourceChanged('file');
  $('#file').click();
});
const clipPicker = $('#clip'), clipCredit = $('#clip-credit');
for (const group of CLIP_GROUPS) {
  const optgroup = document.createElement('optgroup'); optgroup.label = group;
  for (const { id, title } of CLIPS.filter(c => c.group === group)) optgroup.append(new Option(title, id, false, id === clip.id));
  clipPicker.append(optgroup);
}
clipPicker.addEventListener('change', () => { clip = clipById(clipPicker.value); sourceChanged('clip'); });
// The test scenes (scene.js), each with what it stresses as its tooltip; shown while the scene is the source.
const scenePicker = $('#scene');
for (const { id, name, tip } of SCENES) { const option = new Option(name, id, false, id === sceneId); option.title = tip; scenePicker.append(option); }
scenePicker.addEventListener('change', () => { sceneId = sceneById(scenePicker.value).id; sourceChanged('scene'); });
$('#file').addEventListener('change', event => { const selected = event.target.files[0]; if (selected) { file = selected; sourceChanged('file'); } });
// A video file dropped anywhere on the page becomes the source, as the file chooser's.
const droppedVideo = event => [...(event.dataTransfer?.items ?? [])].some(item => item.kind === 'file' && item.type.startsWith('video/'));
document.addEventListener('dragover', event => {
  if (!droppedVideo(event)) return;
  event.preventDefault(); event.dataTransfer.dropEffect = 'copy';
  document.body.classList.add('dropping');
});
document.addEventListener('dragleave', event => { if (!event.relatedTarget) document.body.classList.remove('dropping'); });
document.addEventListener('drop', event => {
  document.body.classList.remove('dropping');
  const dropped = [...(event.dataTransfer?.files ?? [])].find(f => f.type.startsWith('video/'));
  if (!dropped) return;
  event.preventDefault();
  file = dropped; sourceChanged('file');
});
$('#keyframe').addEventListener('click', () => {
  if (!running) return;
  comparison.requestKeyframes();
  for (const panel of panels) if (panel.current.source === 'live') panel.intervene('keyframe', lastTick + 1);
});
// Debug report: a dialog asks whether to embed the coded streams, then the report downloads.
const debugDialog = $('#debug-dialog');
$('#debug-report').addEventListener('click', () => debugDialog.showModal());
// A choice in the More menu closes it, and so do a click elsewhere and Escape.
const moreMenu = $('details.more');
for (const item of document.querySelectorAll('.more-menu button')) item.addEventListener('click', () => { moreMenu.open = false; });
document.addEventListener('pointerdown', event => { if (moreMenu.open && !moreMenu.contains(event.target)) moreMenu.open = false; });
moreMenu.addEventListener('keydown', event => { if (event.key === 'Escape' && moreMenu.open) { moreMenu.open = false; moreMenu.querySelector('summary').focus(); } });
debugDialog.addEventListener('close', () => {
  if (debugDialog.returnValue !== 'download') return;
  downloadReport($('#debug-streams').checked).catch(error => message(`Debug report failed: ${error.message}`));
});
// Page errors go to the event log the debug report keeps.
window.addEventListener('error', event => trace('page error', event.message));
window.addEventListener('unhandledrejection', event => trace('unhandled rejection', event.reason?.message ?? String(event.reason)));
pauseButton.addEventListener('click', togglePlayback);
stepButton.addEventListener('click', () => stepBy(1));
stepBackButton.addEventListener('click', () => stepBy(-1));
// Keyboard shortcuts (shortcuts.js), listed by `?` and in the Pause button's tooltip.
const keysHelp = $('#keys-help');
keysHelp.innerHTML = SHORTCUTS.map(({ keys, help }) => `<span>${keys.map(key => `<kbd>${key}</kbd>`).join(' ')} ${help}</span>`).join('');
pauseButton.title = shortcutHelp();
const layoutPicker = $('#layout');
const SHORTCUT_ACTIONS = {
  toggle: togglePlayback,
  forward: () => stepBy(1), back: () => stepBy(-1),
  jumpForward: () => stepBy(JUMP_FRAMES), jumpBack: () => stepBy(-JUMP_FRAMES),
  home,
  layout: () => {
    const options = [...layoutPicker.options];
    layoutPicker.value = options[(layoutPicker.selectedIndex + 1) % options.length].value;
    layoutPicker.dispatchEvent(new Event('change'));
  },
  analysis: () => $('#analysis-toggle').click(),
  flipA: event => flipDown('A', event), flipB: event => flipDown('B', event),
  help: () => { keysHelp.hidden = !keysHelp.hidden; keysButton.setAttribute('aria-expanded', String(!keysHelp.hidden)); },
};
keysButton.addEventListener('click', () => SHORTCUT_ACTIONS.help());
document.addEventListener('keydown', event => {
  const action = document.querySelector('dialog[open]') ? null : shortcutFor(event);
  if (!action) return;
  event.preventDefault();
  SHORTCUT_ACTIONS[action](event);
});
document.addEventListener('keyup', flipUp);
// A flip held while the page loses focus never sees its key come up: it ends.
window.addEventListener('blur', () => { if (flipKey) { flip = null; flipKey = null; showMirrors(); } });
video.addEventListener('error', () => { if (running) fail('The input video could not be read.'); });
window.addEventListener('pagehide', () => { stop(); if (fileUrl) URL.revokeObjectURL(fileUrl); });
// A hidden tab stops the comparison (and the camera); it restarts when shown again.
// A start while hidden (page opened in a background tab) waits for that too.
document.addEventListener('visibilitychange', () => {
  // A held comparison comes back paused on its instant (start()).
  if (document.hidden) { if (running || preparing) { pendingSeek = heldTick(); stop(); trace('stopped: the tab is hidden'); } return; }
  if (!running && !preparing && !ended) scheduleRestart('tab shown');
});
/**
 * A results-page link (deep-link.js): view A shows the linked reference stream
 * (view B matched to it) or the original source, and view B takes the linked
 * nanocodec settings. False if the URL carries no link.
 */
async function openLink() {
  const link = parseDemoQuery(location.search);
  if (!link) return false;
  trace('link', JSON.stringify(link));
  if (link.clip && CLIPS.some(c => c.id === link.clip)) { clip = clipById(link.clip); clipPicker.value = clip.id; }
  let shown = false;
  if (link.stream) {
    try {
      await panels[0].showStream(link.stream);
      clip = clipById(panels[0].reference.clip); clipPicker.value = clip.id;
      panels[1].match(matchingSettings(panels[0].reference));
      shown = true;
    } catch (error) {
      trace('linked stream unavailable', error.message);
    }
  }
  panels[1].applyLink(link);
  // Without a stream, A shows the original at B's linked size and rate, so the two compare directly.
  if (!shown) panels[0].showOriginal(panels[1].config());
  return true;
}
/**
 * Set up showcase `showcase` (showcases.js): both views, analysis and its layers, on a
 * sample clip (a stream's own); then the comparison restarts on it, as any change does.
 */
async function applyShowcase(showcase) {
  trace('showcase', showcase.id);
  for (const [i, view] of showcase.views.entries()) {
    const panel = panels[i];
    if (view.stream) {
      await panel.showStream(view.stream);
      clip = clipById(panel.reference.clip); clipPicker.value = clip.id;
    } else if (view.original) panel.showOriginal();
    else if (view.live) {
      panel.applyLink(view.live);
      panel.useSpatialLayers(view.live.spatialLayers ?? 1);
      panel.useLinkMode(view.live.link ?? 'bitstream');
    }
  }
  showcase.views.forEach((view, i) => { if (view.match) panels[i].match(matchingSettings(panels[1 - i].reference)); });
  const layers = showcase.analysis ?? [];
  if (layers.length) analysis.showLayers(layers);
  if (analysis.enabled !== Boolean(layers.length)) analysis.setEnabled(Boolean(layers.length));
  // On a sample clip: the one of a stream shown, else the clip picked.
  sourceChanged('clip');
}
const showcaseBar = $('#showcases');
for (const showcase of SHOWCASES) {
  const button = document.createElement('button');
  button.type = 'button'; button.className = 'showcase'; button.textContent = showcase.label; button.title = showcase.tip;
  button.addEventListener('click', () => applyShowcase(showcase).catch(error => message(`Showcase: ${error.message}`)));
  showcaseBar.append(button);
}
/** The opening comparison (a results link, else OPENING_STREAM), then the first start. */
async function openPage() {
  // A linked test scene is the source (no pre-encoded stream can play on it).
  const linkedScene = SCENES.find(scene => scene.id === parseSceneQuery(location.search));
  if (linkedScene) { sceneId = linkedScene.id; scenePicker.value = sceneId; }
  const opening = linkedScene ? 'scene' : 'clip';
  if (await openLink()) { sourceChanged(opening, true); return; }
  if (!LIVE_VIEWS && !linkedScene) {
    try {
      await panels[0].showStream(OPENING_STREAM);
      clip = clipById(panels[0].reference.clip); clipPicker.value = clip.id;
      panels[1].match(matchingSettings(panels[0].reference));
    } catch (error) {
      trace('opening stream unavailable', error.message);
      panels[0].goLive();
    }
  }
  sourceChanged(opening, true);
}
openPage();
