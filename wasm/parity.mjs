// Native == WASM check: node wasm/parity.mjs <nitpick binary> <nitpick.wasm> <model|folder|@list.txt>...
// Both builds must report the same issues (code, severity, pointer, message) for every model,
// apart from IO_ERROR for external files, which only the native build can read.
import { readFileSync, readdirSync, statSync } from "node:fs";
import { join } from "node:path";
import { execFileSync } from "node:child_process";
import { load } from "./nitpick.mjs";

const [native, wasm, ...args] = process.argv.slice(2);
// A folder means every .glb in it (recursively); @file means one path per line in that file.
const expand = (a) =>
  a.startsWith("@")
    ? readFileSync(a.slice(1), "utf8").split(/\r?\n/).filter(Boolean)
    : statSync(a).isDirectory()
      ? readdirSync(a, { recursive: true }).filter((f) => /\.glb$/i.test(f)).sort().map((f) => join(a, f))
      : [a];
const files = args.flatMap(expand);
if (files.length === 0) {
  console.error("no models found: refusing to report success on nothing");
  process.exit(1);
}
const validate = await load(wasm);
let failed = 0;
for (const f of files) {
  let out;
  try {
    out = execFileSync(native, ["--json", f], { encoding: "utf8" });
  } catch (e) {
    out = e.stdout; // exit code 1 means "invalid model", which is a normal result here
  }
  // The WASM build has no file system, so it cannot report IO_ERROR for an external file
  // (a texture next to the model). Those are set aside; every other issue must match.
  const messages = (r) => JSON.stringify(r.issues.messages.filter((m) => m.code !== "IO_ERROR"));
  const a = messages(JSON.parse(out));
  const b = messages(validate(readFileSync(f), f));
  if (a === b) {
    console.log(`same    ${f}`);
  } else {
    failed++;
    console.log(`DIFFERS ${f}\n  native: ${a}\n  wasm:   ${b}`);
  }
}
console.log(`${files.length - failed}/${files.length} identical`);
process.exit(failed ? 1 : 0);
