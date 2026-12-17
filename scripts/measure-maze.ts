// Check the /demos/maze engine (the modgrad-wasm build the page loads) against the SDK's
// native measurement (maze_demo_export → src/demos/maze/data/results_seed<N>.json), on the
// shipped weights and mazes, for each training seed; then write the page's numbers.
//
//   npx tsx scripts/measure-maze.ts check SEED [PER_SET]   wasm vs native on the first PER_SET
//                                                          mazes of every set (default: all);
//                                                          writes data/parity_seed<SEED>.json
//   npx tsx scripts/measure-maze.ts merge                  data/measured.json from the three
//                                                          results and parity files
//
// The walk-solve numbers are the native run's over every shipped maze (same Rust code, same
// weights, same mazes); `check` is what ties them to the wasm the page runs: the same
// most-certain tick and the same verdict at 160 ticks, maze by maze.
import { readFileSync, writeFileSync, existsSync } from "fs";
import { join, dirname } from "path";
import { fileURLToPath } from "url";
import init, { conv_maze_forward, load_conv_maze } from "../src/demos/maze/engine/modgrad_wasm.js";
import { parseMazes, bestTick, type MazeOut } from "../src/demos/maze/mazes";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const data = join(root, "src/demos/maze/data");
const SEEDS = [0, 1, 2];
const buf = (p: string) => { const b = readFileSync(p); return b.buffer.slice(b.byteOffset, b.byteOffset + b.byteLength) as ArrayBuffer; };
const json = (f: string) => JSON.parse(readFileSync(join(data, f), "utf-8"));
const [cmd, seedArg, perArg] = process.argv.slice(2);

if (cmd === "check") {
  const seed = Number(seedArg);
  const per = perArg ? Number(perArg) : Infinity;
  await init({ module_or_path: readFileSync(join(root, "src/demos/maze/engine/modgrad_wasm_bg.wasm")) });
  const info = load_conv_maze(new Uint8Array(buf(join(data, `s2_seed${seed}.bin`))));
  const sets = parseMazes(buf(join(data, "mazes.bin")));
  const native = json(`results_seed${seed}.json`);
  const ticks: number = native.ticks;
  let mismatches = 0;
  let checked = 0;
  const ms: Record<string, number> = {};
  for (const s of sets) {
    const want = native.sets[s.name].mazes_solved_and_tick_at_160 as [number, number][];
    if (want.length !== s.mazes.length) throw new Error(`${s.name}: ${want.length} native results for ${s.mazes.length} mazes`);
    const n = Math.min(per, s.mazes.length);
    const t0 = performance.now();
    for (let i = 0; i < n; i++) {
      const m = s.mazes[i];
      const o = conv_maze_forward(m.side, m.open, m.start[0], m.start[1], m.goal[0], m.goal[1], ticks) as MazeOut;
      const b = bestTick(o.entropy, ticks);
      checked++;
      if (b !== o.most_certain_tick || b !== want[i][1] || +o.solved[b] !== want[i][0]) {
        mismatches++;
        console.error(`MISMATCH seed ${seed} ${s.name} #${i}: wasm tick ${b} solved ${o.solved[b]}, native tick ${want[i][1]} solved ${want[i][0]}`);
      }
    }
    ms[s.name] = Math.round((performance.now() - t0) / n);
    console.error(`seed ${seed} ${s.name}: ${n} mazes checked, ${ms[s.name]} ms a forward (${ticks} ticks, node, one thread)`);
  }
  writeFileSync(join(data, `parity_seed${seed}.json`), JSON.stringify({ seed, params: info[2], checked, mismatches, ms_per_forward_node: ms }, null, 2) + "\n");
  if (mismatches) process.exit(1);
} else if (cmd === "merge") {
  const prov = json("provenance.json");
  const res = SEEDS.map((s) => json(`results_seed${s}.json`));
  const par = SEEDS.map((s) => (existsSync(join(data, `parity_seed${s}.json`)) ? json(`parity_seed${s}.json`) : null));
  const names = Object.keys(res[0].sets);
  const sets: Record<string, unknown> = {};
  for (const n of names) {
    const budgets = Object.keys(res[0].sets[n].solve);
    const bySeed = res.map((r) => r.sets[n].solve as Record<string, number>);
    const mean = Object.fromEntries(budgets.map((t) => [t, bySeed.reduce((a, s) => a + s[t], 0) / bySeed.length]));
    const exBySeed = res.map((r) => r.sets[n].exact as Record<string, number>);
    const exMean = Object.fromEntries(budgets.map((t) => [t, exBySeed.reduce((a, s) => a + s[t], 0) / exBySeed.length]));
    sets[n] = { side: res[0].sets[n].side, cells: res[0].sets[n].cells, n: res[0].sets[n].n, solve_by_seed: bySeed, mean, exact_by_seed: exBySeed, exact_mean: exMean };
  }
  const result = {
    script: "scripts/measure-maze.ts",
    what: res[0].what,
    ticks: res[0].ticks,
    default_seed: 0,
    default_rule: "the first training seed (seed 0); all three are shipped and the page's headline is their mean",
    model: { name: res[0].model.name, params: res[0].model.params, train_ticks: res[0].model.train_ticks },
    seeds: SEEDS,
    sets,
    wasm_parity: par.map((p, i) => ({ seed: SEEDS[i], checked: p?.checked ?? 0, mismatches: p?.mismatches ?? null })),
    wasm_ms_per_forward_node: par[0]?.ms_per_forward_node ?? null,
    sdk_commit: prov.sdk_commit,
    measured: new Date().toLocaleDateString("sv-SE"),
  };
  writeFileSync(join(data, "measured.json"), JSON.stringify(result, null, 2) + "\n");
  console.log(JSON.stringify(result, null, 2));
} else {
  console.error("usage: measure-maze.ts check SEED [PER_SET] | merge");
  process.exit(2);
}
