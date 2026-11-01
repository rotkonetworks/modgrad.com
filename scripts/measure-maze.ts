// Check the /demos/maze engine (the modgrad-wasm build the page loads) against the SDK's
// native measurement (maze_demo_export → src/demos/maze/data/results.json), on the
// shipped weights and mazes, and time it.
//
//   npx tsx scripts/measure-maze.ts [PER_SET]
//
// For the first PER_SET mazes of every shipped set (default 40), the wasm forward at 160
// ticks must give the same most-certain tick and the same verdict as the native run. The
// page's walk-solve numbers are the native run's over every shipped maze (same Rust code,
// same weights, same mazes); this script is what ties them to the wasm the page runs.
// Writes src/demos/maze/data/measured.json.
import { readFileSync, writeFileSync } from "fs";
import { join, dirname } from "path";
import { fileURLToPath } from "url";
import init, { conv_maze_forward, load_conv_maze } from "../src/demos/maze/engine/modgrad_wasm.js";
import { parseMazes, bestTick, type MazeOut } from "../src/demos/maze/mazes";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const data = join(root, "src/demos/maze/data");
const per = Number(process.argv[2] ?? 40);
const buf = (p: string) => { const b = readFileSync(p); return b.buffer.slice(b.byteOffset, b.byteOffset + b.byteLength) as ArrayBuffer; };

await init({ module_or_path: readFileSync(join(root, "src/demos/maze/engine/modgrad_wasm_bg.wasm")) });
const info = load_conv_maze(new Uint8Array(buf(join(data, "s2.bin"))));
const sets = parseMazes(buf(join(data, "mazes.bin")));
const native = JSON.parse(readFileSync(join(data, "results.json"), "utf-8"));
const ticks: number = native.ticks;

let mismatches = 0;
const timing: Record<string, number> = {};
for (const s of sets) {
  const want = native.sets[s.name].mazes_solved_and_tick_at_160 as [number, number][];
  if (want.length !== s.mazes.length) throw new Error(`${s.name}: ${want.length} native results for ${s.mazes.length} mazes`);
  const t0 = performance.now();
  for (let i = 0; i < Math.min(per, s.mazes.length); i++) {
    const m = s.mazes[i];
    const o = conv_maze_forward(m.side, m.open, m.start[0], m.start[1], m.goal[0], m.goal[1], ticks) as MazeOut;
    const b = bestTick(o.entropy, ticks);
    if (b !== o.most_certain_tick || b !== want[i][1] || +o.solved[b] !== want[i][0]) {
      mismatches++;
      console.error(`MISMATCH ${s.name} #${i}: wasm tick ${b} solved ${o.solved[b]}, native tick ${want[i][1]} solved ${want[i][0]}`);
    }
  }
  timing[s.name] = Math.round((performance.now() - t0) / Math.min(per, s.mazes.length));
  console.error(`${s.name}: ${Math.min(per, s.mazes.length)} mazes checked, ${timing[s.name]} ms a forward (${ticks} ticks, node, one thread)`);
}
const prov = JSON.parse(readFileSync(join(data, "provenance.json"), "utf-8"));
const result = {
  script: "scripts/measure-maze.ts",
  what: native.what,
  ticks,
  model: { ...native.model, params_loaded_by_wasm: info[2] },
  sets: Object.fromEntries(sets.map((s) => [s.name, { side: s.side, cells: native.sets[s.name].cells, n: s.mazes.length, solve: native.sets[s.name].solve }])),
  wasm_parity: { per_set: per, mismatches },
  wasm_ms_per_forward_node: timing,
  sdk_commit: prov.sdk_commit,
  measured: new Date().toLocaleDateString("sv-SE"),
};
writeFileSync(join(data, "measured.json"), JSON.stringify(result, null, 2) + "\n");
console.log(JSON.stringify(result, null, 2));
if (mismatches) process.exit(1);
