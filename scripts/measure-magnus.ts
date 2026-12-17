// Measure the /demos/magnus page's recall code (src/demos/magnus/recall.ts) on exactly the
// files the page ships (src/demos/magnus/data/*), over all of §12's near and far cues at
// N = 10,000, B = 32 (docs/design/carlsen-test.md in the SDK).
//
//   npx tsx scripts/measure-magnus.ts
//
// Writes src/demos/magnus/data/measured.json, which the page imports for its numbers.
// Checks, and fails on: the replayed cue boards, the codes, and every arm's top 5 and named
// game against the SDK exporter's parity.json (first 100 cues of each kind); and the
// accuracy against the exporter's results.json (computed in Rust on the same cues).
import { readFileSync, writeFileSync } from "fs";
import { join, dirname } from "path";
import { fileURLToPath } from "url";
import { boardAt, hex, learnedCode, loadStore, recall, sketchCode, type Arm, type Board } from "../src/demos/magnus/recall";

const dir = join(dirname(fileURLToPath(import.meta.url)), "../src/demos/magnus/data");
const buf = (f: string) => {
  const b = readFileSync(join(dir, f));
  return b.buffer.slice(b.byteOffset, b.byteOffset + b.byteLength) as ArrayBuffer;
};
const json = (f: string) => JSON.parse(readFileSync(join(dir, f), "utf-8"));

const t0 = performance.now();
const s = loadStore({
  moves: buf("moves.bin"),
  anchors: buf("anchors.bin"),
  encoder: buf("encoder.bin"),
  sketch: buf("sketch.bin"),
  meta: json("meta.json"),
});
const tLoad = performance.now() - t0;
const cues: Record<"near" | "far", [number, number][]> = json("cues.json");
const parity = json("parity.json");
const rust = json("results.json");

const boardHex = (b: Board) => {
  let out = "";
  for (let w = 0; w < 4; w++) {
    let word = 0n;
    for (let q = 0; q < 16; q++) word |= BigInt(b[w * 16 + q]) << BigInt(4 * q);
    out += word.toString(16).padStart(16, "0");
  }
  return out;
};

const ARMS: [Arm, string][] = [["raw", "near-sub"], ["sketch", "sketch"], ["learned", "learned"]];
let mismatches = 0;
const fail = (msg: string) => {
  mismatches++;
  if (mismatches <= 20) console.error("MISMATCH", msg);
};

const out: Record<string, unknown> = {};
const times: number[] = [];
for (const kind of ["near", "far"] as const) {
  const tally: Record<Arm, [number, number, number]> = { raw: [0, 0, 0], sketch: [0, 0, 0], learned: [0, 0, 0] };
  cues[kind].forEach(([g, ply], ci) => {
    const b = boardAt(s, g, ply);
    const truth = s.meta(g);
    const p = ci < parity[kind].length ? parity[kind][ci] : null;
    if (p) {
      if (p.game !== g || p.ply !== ply) fail(`${kind} ${ci}: cue order`);
      if (p.board !== boardHex(b)) fail(`${kind} ${ci}: board`);
      if (p.learned_code !== hex(learnedCode(s, b))) fail(`${kind} ${ci}: learned code ${p.learned_code} vs ${hex(learnedCode(s, b))}`);
      if (p.sketch_code !== hex(sketchCode(s, b))) fail(`${kind} ${ci}: sketch code`);
    }
    for (const [arm, rname] of ARMS) {
      const t = performance.now();
      const r = recall(s, arm, b);
      times.push(performance.now() - t);
      if (p) {
        const want = p[rname];
        const got = r.hits.map((h) => [h.dist, h.entry]);
        if (JSON.stringify(want.hits) !== JSON.stringify(got) || want.named !== r.named) fail(`${kind} ${ci} ${arm}: hits`);
      }
      const named = s.meta(r.named);
      tally[arm][0] += +(r.named === g);
      tally[arm][1] += +(named.white === truth.white);
      tally[arm][2] += +(named.black === truth.black);
    }
  });
  const m = cues[kind].length;
  const arms: Record<string, unknown> = {};
  for (const [arm, rname] of ARMS) {
    const [game, white, black] = tally[arm].map((x) => x / m);
    arms[arm] = { right_game: game, right_white: white, right_black: black };
    const r = rust.results[kind].arms[rname];
    if (Math.abs(r.right_game - game) > 1e-9 || Math.abs(r.right_white - white) > 1e-9 || Math.abs(r.right_black - black) > 1e-9)
      fail(`${kind} ${arm}: accuracy differs from the exporter's (${r.right_game} vs ${game})`);
  }
  out[kind] = { cues: m, arms };
}

times.sort((a, b) => a - b);
const prov = json("provenance.json");
const result = {
  script: "scripts/measure-magnus.ts",
  what: rust.what,
  not_section_12: rust.not_section_12,
  store: rust.store,
  far_mean_plies_to_nearest_kept: rust.far_mean_plies_to_nearest_kept,
  results: out,
  parity: { cues_checked: parity.near.length + parity.far.length, mismatches },
  timing_ms: { load: Math.round(tLoad), recall_median: +times[times.length >> 1].toFixed(2), recall_p99: +times[Math.floor(times.length * 0.99)].toFixed(2) },
  sdk_commit: prov.sdk_commit,
  measured: new Date().toLocaleDateString("sv-SE"),
};
writeFileSync(join(dir, "measured.json"), JSON.stringify(result, null, 2) + "\n");
console.log(JSON.stringify(result, null, 2));
if (mismatches) {
  console.error(`${mismatches} mismatches against the SDK exporter`);
  process.exit(1);
}
