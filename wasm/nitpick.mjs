// Run the WASM build of nitpick from Node: node wasm/nitpick.mjs <nitpick.wasm> <model.glb>...
// Prints one Khronos-style JSON report per file, like `nitpick --json`.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

export async function load(wasmPath) {
  const { instance } = await WebAssembly.instantiate(readFileSync(wasmPath), {});
  const x = instance.exports;
  // Pass the file name when there is one: like Khronos, a .glb is read as GLB and a .gltf as
  // JSON whatever the bytes say. With no name, or another extension, the first bytes decide.
  return (bytes, name) => {
    const glb = /\.glb$/i.test(name ?? "") ? 1 : /\.gltf$/i.test(name ?? "") ? 0 : -1;
    const ptr = x.nitpick_alloc(bytes.length);
    new Uint8Array(x.memory.buffer, ptr, bytes.length).set(bytes);
    const len = x.nitpick_validate(ptr, bytes.length, glb);
    x.nitpick_free(ptr, bytes.length);
    // Read the report only after validating: memory.buffer may have grown and been replaced.
    const out = new Uint8Array(x.memory.buffer, x.nitpick_report_ptr(), len);
    return JSON.parse(new TextDecoder().decode(out));
  };
}

// Run as a script (not when imported by parity.mjs).
if (process.argv[1] && import.meta.filename === resolve(process.argv[1])) {
  const [wasm, ...files] = process.argv.slice(2);
  if (!wasm || files.length === 0) {
    console.error("usage: node wasm/nitpick.mjs <nitpick.wasm> <model.glb>...");
    process.exit(2);
  }
  const validate = await load(wasm);
  for (const f of files) console.log(JSON.stringify(validate(readFileSync(f), f)));
}
