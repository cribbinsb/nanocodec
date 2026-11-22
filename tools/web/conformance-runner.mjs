// Official conformance corpora through the browser module (web/pkg) under node,
// split into packets exactly as the page's benchmarks split them (packets.mjs).
// The native decoder's corpus runs (tools/ci/conformance.py) do not see the
// browser entry point or the splitter: the HEVC vector DELTAQP_B_SONY_3 (four
// slices per picture) decoded natively but failed here, because the splitter
// then cut one packet per slice (2026-11-22).
//
//   node conformance-runner.mjs --pkg DIR --codec C --manifest JSON --streams DIR
//        [--ordered] [--must-pass FILE] [--only A,B] [--jobs N]
//
// Each 8-bit 4:2:0 progressive stream is decoded with BrowserDecoder.decode,
// one packet per picture, taking every picture it shows (next_frame, and
// finish at the end, where the module has them), cropped Y, Cb, Cr.
// --ordered: the codec's browser decoder shows pictures in output order (HEVC,
// AV1, VP9), so they must equal the reference's in order: picture by picture
// where the manifest has per-picture MD5s, else (pictures of changing size)
// as one whole-output MD5. Without it (H.264 and VVC show pictures in decoding
// order) only streams with per-picture MD5s are compared, as multisets.
// Deeper streams are left out: the browser shows them shifted to 8 bits.
// Exit status 0 when every stream matches, or with --must-pass FILE (one name
// per line, # comments) every listed one.
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { availableParallelism } from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { Worker, isMainThread, parentPort, workerData } from 'node:worker_threads';
import { streamPackets } from './packets.mjs';

/** The shown pictures' MD5s and the MD5 of all of them, or the error that stopped the decode. */
async function decodeStream({ pkg, codec, file }) {
  const module = await import(pathToFileURL(path.join(pkg, 'nc_web.js')).href);
  await module.default({ module_or_path: readFileSync(path.join(pkg, 'nc_web_bg.wasm')) });
  const decoder = new module.BrowserDecoder(codec);
  const md5s = [], whole = createHash('md5');
  const take = () => {
    const picture = decoder.decoded_i420();
    whole.update(picture);
    md5s.push(createHash('md5').update(picture).digest('hex'));
  };
  // Modules before output-order display have neither.
  const drain = () => { while ('next_frame' in decoder && decoder.next_frame()) take(); };
  try {
    for (const packet of streamPackets(new Uint8Array(readFileSync(file)), codec)) {
      decoder.decode(packet);
      if (decoder.frame_shown) take();
      drain();
    }
    if ('finish' in decoder) decoder.finish();
    drain();
    return { md5s, whole: whole.digest('hex') };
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
  const args = { jobs: Math.min(8, availableParallelism()), only: '', ordered: false };
  for (let i = 0; i < argv.length; i++) {
    const key = argv[i].replace(/^--/, '').replace(/-([a-z])/g, (_, c) => c.toUpperCase());
    args[key] = key === 'ordered' ? true : argv[++i];
  }
  for (const key of ['pkg', 'codec', 'manifest', 'streams']) if (!args[key]) throw new Error(`--${key} is required`);
  return args;
}

/** The stream names in a list file: each line that is not a comment. */
function nameList(file) {
  return new Set(readFileSync(file, 'utf8').split('\n').map(l => l.trim()).filter(n => n && !n.startsWith('#')));
}

/** The manifest entries this check can compare: 8-bit 4:2:0 progressive, per-picture MD5s unless ordered. */
function comparable(manifest, only, ordered) {
  const data = JSON.parse(readFileSync(manifest, 'utf8'));
  const names = new Set(only ? only.split(',') : []);
  return (Array.isArray(data) ? data : data.streams).filter(e =>
    (ordered || e.frame_md5?.length) && e.chroma_format === '4:2:0' && e.bit_depth?.every(d => d === 8)
    && (e.scan ?? 'progressive') === 'progressive' && (!names.size || names.has(e.name)));
}

/** Why the shown pictures are not the reference's, or null when they are. */
function mismatch(entry, { md5s, whole, error }, ordered) {
  const want = entry.frame_md5?.length ? entry.frame_md5 : null;
  if (error) return `${error} after ${md5s.length}${want ? ` of ${want.length}` : ''} pictures`;
  if (!want) return whole === entry.md5 ? null : `the ${md5s.length} pictures differ from the reference's output`;
  if (md5s.length !== want.length) return `${md5s.length} pictures, the reference has ${want.length}`;
  if (ordered) {
    const first = md5s.findIndex((m, i) => m !== want[i]);
    return first < 0 ? null : `picture ${first} (output order) differs from the reference`;
  }
  const sorted = [...want].sort(), got = [...md5s].sort();
  const wrong = got.filter((m, i) => m !== sorted[i]).length;
  return wrong ? `${wrong} pictures differ from the reference` : null;
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  const entries = comparable(args.manifest, args.only, args.ordered);
  const mustPass = args.mustPass ? nameList(args.mustPass) : null;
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
    worker.on('message', result => { results.set(entry.name, mismatch(entry, result, args.ordered)); next(); });
    worker.on('error', error => { results.set(entry.name, `worker: ${error}`); resolve(); });
    next();
  })));
  let failedRequired = 0;
  for (const entry of entries) {
    const problem = results.has(entry.name) ? results.get(entry.name) : 'not run';
    const required = !mustPass || mustPass.has(entry.name);
    if (problem && required) failedRequired++;
    if (problem) console.log(`${required ? 'FAIL' : 'fail (not required)'} ${entry.name}: ${problem}`);
  }
  const passed = entries.filter(e => results.has(e.name) && !results.get(e.name)).length;
  console.log(`${args.codec} WASM (${path.basename(path.resolve(args.pkg))}): ${passed}/${entries.length} streams match the reference`
    + (mustPass ? `, ${failedRequired} required failing` : ''));
  process.exit(failedRequired ? 1 : 0);
}
