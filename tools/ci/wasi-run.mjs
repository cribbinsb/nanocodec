// Run a wasm32-wasip1 binary under Node's WASI implementation.
//
//   node tools/ci/wasi-run.mjs target/wasm32-wasip1/release/nc-checkasm.wasm [args...]
//
// Used by check.sh to run nc-checkasm with the SIMD128 kernels. Exits with
// the program's exit code.
import { readFile } from "node:fs/promises";
import { WASI } from "node:wasi";
import { argv, exit } from "node:process";

const [wasmPath, ...args] = argv.slice(2);
if (!wasmPath) {
  console.error("usage: wasi-run.mjs <module.wasm> [args...]");
  exit(2);
}
const wasi = new WASI({ version: "preview1", args: [wasmPath, ...args], returnOnExit: true });
const module = await WebAssembly.compile(await readFile(wasmPath));
const instance = await WebAssembly.instantiate(module, wasi.getImportObject());
exit(wasi.start(instance));
