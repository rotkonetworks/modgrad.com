// Runs the S2 spatial CTM (modgrad-wasm, conv_maze) off the main thread. One set of weights
// per training seed; `seed` messages switch between them.
import init, { conv_maze_forward, load_conv_maze } from "./engine/modgrad_wasm.js";
import wasmUrl from "./engine/modgrad_wasm_bg.wasm?url";
import seed0 from "./data/s2_seed0.bin?url";
import seed1 from "./data/s2_seed1.bin?url";
import seed2 from "./data/s2_seed2.bin?url";

const WEIGHTS = [seed0, seed1, seed2];
type Req =
  | { type: "seed"; seed: number }
  | { type: "run"; id: number; side: number; open: Uint8Array; start: [number, number]; goal: [number, number]; ticks: number };

const engine = init({ module_or_path: wasmUrl });
let loaded = -1;
let loading: Promise<void> = Promise.resolve();

async function useSeed(seed: number) {
  await engine;
  if (seed === loaded) return;
  const w = await fetch(WEIGHTS[seed]).then((r) => r.arrayBuffer());
  const info = load_conv_maze(new Uint8Array(w));
  loaded = seed;
  postMessage({ type: "ready", seed, params: info[2] });
}

onmessage = async (ev: MessageEvent<Req>) => {
  const r = ev.data;
  try {
    if (r.type === "seed") {
      loading = loading.then(() => useSeed(r.seed));
      await loading;
      return;
    }
    await loading;
    const t0 = performance.now();
    const o = conv_maze_forward(r.side, r.open, r.start[0], r.start[1], r.goal[0], r.goal[1], r.ticks);
    const ms = performance.now() - t0;
    const p = Float32Array.from(o.p_path);
    const a = Float32Array.from(o.activity);
    postMessage({ type: "out", id: r.id, ms, seed: loaded, out: { ...o, p_path: p, activity: a } }, { transfer: [p.buffer, a.buffer] });
  } catch (e) {
    postMessage({ type: "error", id: (r as { id?: number }).id, error: String(e) });
  }
};
