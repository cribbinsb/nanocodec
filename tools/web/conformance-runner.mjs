// Official conformance corpora through the browser module (web/pkg) under node,
// split into packets exactly as the page's benchmarks split them (packets.mjs).
// The native decoder's corpus runs (tools/ci/conformance.py) do not see the
// browser entry point or the splitter: the HEVC vector DELTAQP_B_SONY_3 (four
// slices per picture) decoded natively but failed here, because the splitter
// then cut one packet per slice (2026-11-22).
//
//   node conformance-runner.mjs --pkg DIR --codec C --manifest JSON --streams DIR
//        [--must-pass FILE] [--known-failing FILE] [--only A,B] [--jobs N]
//
// Each 8-bit 4:2:0 progressive stream whose manifest entry has per-picture
// MD5s is decoded with BrowserDecoder.decode, one packet per picture. That API
// returns pictures in decoding order, the manifest's are in output order, so
// the two sets of picture MD5s (cropped Y, Cb, Cr) must be equal as multisets.
// Deeper streams are left out: the browser shows them shifted to 8 bits.
// Exit status 0 when every required stream matches: all of them, or with
// --must-pass only those listed; --known-failing (one name per line, then
// `# why`) excuses the listed ones, and a listed stream that matches is
// reported so the list shrinks. Lines starting with # are comments.
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { availableParallelism } from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { Worker, isMainThread, parentPort, workerData } from 'node:worker_threads';
import { streamPackets } from './packets.mjs';

/** Pictures in decoding order as MD5s, or the error that stopped the decode. */
async function decodeStream({ pkg, codec, file }) {
  const module = await import(pathToFileURL(path.join(pkg, 'nc_web.js')).href);
  await module.default({ module_or_path: readFileSync(path.join(pkg, 'nc_web_bg.wasm')) });
  const decoder = new module.BrowserDecoder(codec);
  const md5s = [];
  try {
    for (const packet of streamPackets(new Uint8Array(readFileSync(file)), codec)) {
      decoder.decode(packet);
      if (decoder.frame_shown) md5s.push(createHash('md5').update(decoder.decoded_i420()).digest('hex'));
    }
    return { md5s };
  } catch (error) {
    return { md5s, error: String(error) };
  } finally {
    decoder.free();
  }
}

if (!isMainThread) {
  parentPort.on('message', async job => parentPort.postMessage(await decodeStream({ ...workerData, file: job })));
} else {
  await main();
}

function parseArgs(argv) {
  const args = { jobs: Math.min(8, availableParallelism()), only: '' };
  for (let i = 0; i < argv.length; i += 2) args[argv[i].replace(/^--/, '').replace(/-([a-z])/g, (_, c) => c.toUpperCase())] = argv[i + 1];
  for (const key of ['pkg', 'codec', 'manifest', 'streams']) if (!args[key]) throw new Error(`--${key} is required`);
  return args;
}

/** The stream names in a list file: the first word of each line that is not a comment. */
function nameList(file) {
  return new Set(readFileSync(file, 'utf8').split('\n').map(l => l.trim().split(/\s+/)[0]).filter(n => n && !n.startsWith('#')));
}

/** The manifest entries this check can compare: 8-bit 4:2:0 progressive, per-picture MD5s. */
function comparable(manifest, only) {
  const data = JSON.parse(readFileSync(manifest, 'utf8'));
  const names = new Set(only ? only.split(',') : []);
  return (Array.isArray(data) ? data : data.streams).filter(e =>
    e.frame_md5?.length && e.chroma_format === '4:2:0' && e.bit_depth?.every(d => d === 8)
    && (e.scan ?? 'progressive') === 'progressive' && (!names.size || names.has(e.name)));
}

/** Why the decoded pictures (decoding order) are not the reference's pictures, or null when it is. */
function mismatch(entry, { md5s, error }) {
  if (error) return `${error} after ${md5s.length} of ${entry.frame_md5.length} pictures`;
  if (md5s.length !== entry.frame_md5.length) return `${md5s.length} pictures, the reference has ${entry.frame_md5.length}`;
  const want = [...entry.frame_md5].sort(), got = [...md5s].sort();
  const wrong = got.filter((m, i) => m !== want[i]).length;
  return wrong ? `${wrong} pictures differ from the reference` : null;
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  const entries = comparable(args.manifest, args.only);
  const mustPass = args.mustPass ? nameList(args.mustPass) : null;
  const known = args.knownFailing ? nameList(args.knownFailing) : new Set();
  const results = new Map();
  const queue = [...entries];
  const workers = Array.from({ length: Math.min(+args.jobs, queue.length) }, () =>
    new Worker(new URL(import.meta.url), { workerData: { pkg: path.resolve(args.pkg), codec: args.codec } }));
  await Promise.all(workers.map(worker => new Promise(resolve => {
    let entry;
    const next = () => {
      entry = queue.shift();
      if (!entry) { worker.terminate(); resolve(); return; }
      worker.postMessage(path.join(args.streams, entry.bitstream));
    };
    worker.on('message', result => { results.set(entry.name, mismatch(entry, result)); next(); });
    worker.on('error', error => { results.set(entry.name, `worker: ${error}`); resolve(); });
    next();
  })));
  let failedRequired = 0;
  for (const entry of entries) {
    const problem = results.has(entry.name) ? results.get(entry.name) : 'not run';
    const required = (!mustPass || mustPass.has(entry.name)) && !known.has(entry.name);
    if (!problem && known.has(entry.name)) console.log(`now matches ${entry.name}: remove it from ${args.knownFailing}`);
    if (problem && required) failedRequired++;
    if (problem) console.log(`${required ? 'FAIL' : 'fail (not required)'} ${entry.name}: ${problem}`);
  }
  const passed = entries.filter(e => results.has(e.name) && !results.get(e.name)).length;
  console.log(`${args.codec} WASM (${path.basename(path.resolve(args.pkg))}): ${passed}/${entries.length} streams match the reference`
    + (mustPass || known.size ? `, ${failedRequired} required failing` : ''));
  process.exit(failedRequired ? 1 : 0);
}
