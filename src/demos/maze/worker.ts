// Runs the S2 spatial CTM (modgrad-wasm, conv_maze) off the main thread.
import init, { conv_maze_forward, load_conv_maze } from "./engine/modgrad_wasm.js";
import wasmUrl from "./engine/modgrad_wasm_bg.wasm?url";
import weightsUrl from "./data/s2.bin?url";

type Req = { id: number; side: number; open: Uint8Array; start: [number, number]; goal: [number, number]; ticks: number };

const ready = (async () => {
  const [, w] = await Promise.all([init({ module_or_path: wasmUrl }), fetch(weightsUrl).then((r) => r.arrayBuffer())]);
  return load_conv_maze(new Uint8Array(w));
})();

ready.then(
  (info) => postMessage({ type: "ready", params: info[2] }),
  (e) => postMessage({ type: "error", error: String(e) }),
);

onmessage = async (ev: MessageEvent<Req>) => {
  const r = ev.data;
  try {
    await ready;
    const t0 = performance.now();
    const o = conv_maze_forward(r.side, r.open, r.start[0], r.start[1], r.goal[0], r.goal[1], r.ticks);
    const ms = performance.now() - t0;
    const p = Float32Array.from(o.p_path);
    const a = Float32Array.from(o.activity);
    postMessage({ type: "out", id: r.id, ms, out: { ...o, p_path: p, activity: a } }, { transfer: [p.buffer, a.buffer] });
  } catch (e) {
    postMessage({ type: "error", id: r.id, error: String(e) });
  }
};
