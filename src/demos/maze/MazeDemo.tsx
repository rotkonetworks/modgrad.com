import { A } from "@solidjs/router";
import { For, Show, createEffect, createMemo, createSignal, onCleanup, onMount } from "solid-js";
import { useDocMeta } from "@/lib/meta";
import { boardUrl } from "@/demos/registry";
import { drawMaze, geometry, type Layer, type MazeTheme } from "./draw";
import { DX, DY, bestTick, parseMazes, routeCells, type Maze, type MazeOut, type MazeSet } from "./mazes";
import measured from "./data/measured.json";
import mazesUrl from "./data/mazes.bin?url";

const TICKS = measured.ticks;
const SETS = ["11s", "17a", "25a", "33a"] as const;
type SetName = (typeof SETS)[number];
type SetStats = { side: number; cells: number; n: number; solve_by_seed: Record<string, number>[]; mean: Record<string, number>; exact_mean: Record<string, number> };
const M = measured.sets as unknown as Record<SetName, SetStats>;
const SEEDS = measured.seeds;
const MISMATCHES = measured.wasm_parity.reduce((a, p) => a + (p.mismatches ?? 0), 0);
const CHECKED = measured.wasm_parity.reduce((a, p) => a + p.checked, 0);
const pct = (x: number) => `${(100 * x).toFixed(1)}%`;
const PLAY_MS = 3600; // one pass over all ticks

type Out = MazeOut & { p_path: Float32Array; activity: Float32Array };

function theme(): MazeTheme {
  const cs = getComputedStyle(document.documentElement);
  const v = (n: string) => cs.getPropertyValue(n).trim();
  const dark = document.documentElement.dataset.theme === "dark";
  return {
    wall: dark ? "#0d0c12" : "#1b1822",
    open: dark ? "#2a2836" : "#ffffff",
    line: v("--line"),
    accent: v("--accent"),
    warm: "#f59e0b",
    cool: dark ? "#2dd4bf" : "#0d9488",
    miss: "#e0564e",
    pos: v("--pos"),
  };
}

export default function MazeDemo() {
  useDocMeta(() => ({
    title: "Maze solver",
    description: "A Continuous Thought Machine on the pixel lattice solves mazes in your browser: watch its path estimate spread over internal ticks, then the route it walks.",
    path: "/demos/maze",
  }));

  const [sets, setSets] = createSignal<MazeSet[] | null>(null);
  const [setName, setSetName] = createSignal<SetName>("11s");
  const [idx, setIdx] = createSignal(0);
  const [custom, setCustom] = createSignal<Maze | null>(null);
  const [out, setOut] = createSignal<Out | null>(null);
  const [runMs, setRunMs] = createSignal(0);
  const [busy, setBusy] = createSignal(true);
  const [engine, setEngine] = createSignal<"loading" | "ready" | "error">("loading");
  const [seed, setSeed] = createSignal(measured.default_seed);
  const [error, setError] = createSignal<string | null>(null);
  const [tick, setTick] = createSignal(0);
  const [playing, setPlaying] = createSignal(false);
  const [layer, setLayer] = createSignal<Layer>("change");
  const [drawMode, setDrawMode] = createSignal(false);
  const [hover, setHover] = createSignal<number | null>(null);
  let canvas!: HTMLCanvasElement;
  let wrap!: HTMLDivElement;
  let worker: Worker | null = null;
  let reqId = 0;
  let raf = 0;

  const maze = createMemo<Maze | null>(() => custom() ?? sets()?.find((s) => s.name === setName())?.mazes[idx()] ?? null);

  const run = (m: Maze) => {
    if (!worker) return;
    setBusy(true);
    setPlaying(false);
    worker.postMessage({ type: "run", id: ++reqId, side: m.side, open: m.open, start: m.start, goal: m.goal, ticks: TICKS });
  };

  const pickMaze = (name: SetName) => {
    const s = sets()?.find((x) => x.name === name);
    if (!s) return;
    setCustom(null);
    setSetName(name);
    setIdx(Math.floor(Math.random() * s.mazes.length));
  };

  onMount(() => {
    worker = new Worker(new URL("./worker.ts", import.meta.url), { type: "module" });
    worker.postMessage({ type: "seed", seed: seed() });
    worker.onmessage = (e) => {
      const msg = e.data;
      if (msg.type === "ready") setEngine("ready");
      else if (msg.type === "error") {
        setEngine("error");
        setError(msg.error);
        setBusy(false);
      } else if (msg.type === "out" && msg.id === reqId) {
        setOut(msg.out as Out);
        setRunMs(msg.ms);
        setBusy(false);
        setTick(0);
        setPlaying(true);
      }
    };
    fetch(mazesUrl)
      .then((r) => r.arrayBuffer())
      .then((b) => {
        setSets(parseMazes(b));
        pickMaze("11s");
      })
      .catch((e) => setError(String(e)));
    const ro = new ResizeObserver(() => paint());
    ro.observe(wrap);
    const mo = new MutationObserver(() => paint());
    mo.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
    onCleanup(() => {
      ro.disconnect();
      mo.disconnect();
      worker?.terminate();
      cancelAnimationFrame(raf);
    });
  });

  const pickSeed = (s: number) => {
    if (s === seed() || !worker) return;
    setSeed(s);
    setEngine("loading");
    worker.postMessage({ type: "seed", seed: s });
    const m = maze();
    if (m) { setOut(null); run(m); }
  };

  // run whenever the maze changes (debounced for drawing)
  let debounce = 0;
  createEffect(() => {
    const m = maze();
    if (!m) return;
    setOut(null);
    clearTimeout(debounce);
    debounce = window.setTimeout(() => run(m), custom() ? 250 : 0);
  });

  // playback
  createEffect(() => {
    if (!playing() || !out()) return;
    const n = out()!.ticks;
    const start = performance.now() - (tick() / Math.max(1, n - 1)) * PLAY_MS;
    const step = (now: number) => {
      const t = Math.max(0, Math.min(n - 1, Math.floor(((now - start) / PLAY_MS) * (n - 1))));
      setTick(t);
      if (t >= n - 1) {
        setPlaying(false);
        return;
      }
      raf = requestAnimationFrame(step);
    };
    raf = requestAnimationFrame(step);
    onCleanup(() => cancelAnimationFrame(raf));
  });

  const answer = createMemo(() => {
    const o = out();
    if (!o) return null;
    const b = bestTick(o.entropy, o.ticks);
    return { tick: b, solved: o.solved[b] };
  });
  // shown once playback has reached the answer tick (or stopped)
  const answerShown = () => !!answer() && (!playing() || tick() >= answer()!.tick);
  // is the goal reachable at all? (a drawn maze may wall it off)
  const reachable = createMemo(() => {
    const m = maze();
    if (!m) return true;
    const k = (m.side - 1) / 2;
    const seen = new Uint8Array(k * k);
    const q: [number, number][] = [m.start];
    seen[m.start[0] * k + m.start[1]] = 1;
    while (q.length) {
      const [y, x] = q.pop()!;
      if (y === m.goal[0] && x === m.goal[1]) return true;
      for (let d = 0; d < 4; d++) {
        const ny = y + DY[d], nx = x + DX[d];
        if (ny < 0 || nx < 0 || ny >= k || nx >= k || seen[ny * k + nx]) continue;
        const gap = (2 * y + 1 + DY[d]) * m.side + 2 * x + 1 + DX[d];
        if (!m.open[gap] || !m.open[(2 * ny + 1) * m.side + 2 * nx + 1]) continue;
        seen[ny * k + nx] = 1;
        q.push([ny, nx]);
      }
    }
    return false;
  });

  // colour scale for the change layer: the 98th percentile of |Δp| over the run
  const changeScale = createMemo(() => {
    const o = out();
    if (!o) return 1;
    const n = o.side * o.side;
    const d: number[] = [];
    for (let t = 1; t < o.ticks; t++) for (let i = 0; i < n; i++) {
      const v = Math.abs(o.p_path[t * n + i] - o.p_path[(t - 1) * n + i]);
      if (v > 1e-3) d.push(v);
    }
    if (!d.length) return 1;
    d.sort((a, b) => a - b);
    return Math.max(0.02, d[Math.floor(d.length * 0.98)]);
  });
  const actRange = createMemo(() => {
    const o = out();
    if (!o) return [0, 1];
    let lo = Infinity;
    let hi = -Infinity;
    for (const v of o.activity) { if (v < lo) lo = v; if (v > hi) hi = v; }
    return [lo, hi];
  });

  function paint() {
    const m = maze();
    if (!m || !canvas) return;
    const w = Math.floor(wrap.clientWidth);
    const dpr = window.devicePixelRatio || 1;
    if (canvas.width !== Math.round(w * dpr)) {
      canvas.width = Math.round(w * dpr);
      canvas.height = Math.round(w * dpr);
      canvas.style.width = `${w}px`;
      canvas.style.height = `${w}px`;
    }
    const ctx = canvas.getContext("2d")!;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    const o = out();
    const n = m.side * m.side;
    const t = Math.max(0, Math.min(tick(), (o?.ticks ?? 1) - 1));
    let p: Float32Array | null = null;
    let pPrev: Float32Array | null = null;
    let act: Float32Array | null = null;
    let route: [number, number][] | null = null;
    let reached = false;
    if (o && o.side === m.side) {
      p = o.p_path.subarray(t * n, (t + 1) * n);
      pPrev = t > 0 ? o.p_path.subarray((t - 1) * n, t * n) : null;
      const [lo, hi] = actRange();
      const raw = o.activity.subarray(t * n, (t + 1) * n);
      act = raw.map((v) => (v - lo) / Math.max(1e-6, hi - lo));
      route = routeCells(m.start, o.routes[t]);
      reached = o.solved[t];
    }
    const isAnswer = !!answer() && t === answer()!.tick && answerShown() && reachable();
    drawMaze(ctx, w, { side: m.side, open: m.open, start: m.start, goal: m.goal, p, pPrev, act, layer: layer(), changeScale: changeScale(), route, reached, isAnswer, hover: drawMode() ? hover() : null }, theme());
  }
  createEffect(() => {
    maze(); out(); tick(); layer(); hover(); drawMode();
    paint();
  });

  const pixelAt = (ev: PointerEvent) => {
    const m = maze();
    if (!m) return null;
    const rect = canvas.getBoundingClientRect();
    const { gap, cell } = geometry(rect.width, m.side);
    const c = Math.floor((ev.clientX - rect.left - gap / 2) / (cell + gap));
    const r = Math.floor((ev.clientY - rect.top - gap / 2) / (cell + gap));
    if (r <= 0 || c <= 0 || r >= m.side - 1 || c >= m.side - 1) return null;
    const isEnd = (q: [number, number]) => 2 * q[0] + 1 === r && 2 * q[1] + 1 === c;
    if (isEnd(m.start) || isEnd(m.goal)) return null;
    return r * m.side + c;
  };
  const toggle = (ev: PointerEvent) => {
    if (!drawMode()) return;
    const i = pixelAt(ev);
    const m = maze();
    if (i === null || !m) return;
    const open = m.open.slice();
    open[i] = open[i] ? 0 : 1;
    setCustom({ ...m, open });
  };

  const trained = boardUrl("maze");
  const sideLabel = (n: SetName) => `${M[n].side}×${M[n].side}`;

  return (
    <section class="container-page pt-12 pb-20 sm:pt-16">
      <A href="/demos" class="text-[.9rem] text-mute hover:text-dim">← Demos</A>
      <h1 class="mt-3 text-[clamp(1.9rem,4.6vw,2.9rem)] leading-[1.06] font-650 tracking-[-0.03em]">Maze solver</h1>
      <p class="mt-4 text-[1.06rem] text-dim max-w-[64ch] leading-relaxed">
        A Continuous Thought Machine that runs the same small network at every pixel of the maze, for {TICKS} internal ticks. It was trained only on {sideLabel("11s")} mazes. Watch where its path estimate changes at each tick, then the route it walks on its own estimate. The model alone decides the route; the page reads the walls only to check it.
      </p>
      <p class="mt-3 text-[.92rem] text-mute max-w-[72ch] leading-relaxed">
        This is an easier version of the CTM paper's maze task: the model marks which squares are on the path, learning from a label on every square, instead of writing the route out as moves. A plain recurrent network trained the same way (DeepThinking-style, not a CTM; our maze_dt run) also solves {sideLabel("11s")} mazes. The CTM's edge is on bigger mazes, and modest: at the pre-registered budget of 4 ticks per side it marks the exact path in {pct(M["25a"].exact_mean["100"])} of 25×25 and {pct(M["33a"].exact_mean["132"])} of 33×33 mazes, against that network's 66.6% and 37.2% (3-seed means).
      </p>

      <div class="mt-8 grid gap-6 lg:grid-cols-[minmax(0,1.25fr)_minmax(0,1fr)] items-start">
        <div class="card min-w-0">
          <div class="flex items-center justify-between gap-3 text-[.84rem] text-mute">
            <span class="eyebrow">
              <Show when={custom()} fallback={<>maze {idx() + 1} of {M[setName()].n} · {sideLabel(setName())}</>}>your maze · {maze()?.side}×{maze()?.side}</Show>
            </span>
            <span class="tabular-nums">tick {out() ? tick() + 1 : "–"} / {TICKS}</span>
          </div>
          <div ref={wrap} class="mt-3 relative w-full aspect-square">
            <canvas
              ref={canvas}
              class="block rounded-[6px]"
              style={{ cursor: drawMode() ? "crosshair" : "default", "touch-action": drawMode() ? "none" : "auto" }}
              onPointerDown={toggle}
              onPointerMove={(e) => drawMode() && setHover(pixelAt(e))}
              onPointerLeave={() => setHover(null)}
              aria-label="the maze, the model's path estimate and its walked route"
              role="img"
            />
            <Show when={!maze() || busy()}>
              <div class="absolute inset-0 grid place-items-center pointer-events-none">
                <span class="tag bg-panel fade-in">{engine() === "loading" ? "Loading the model…" : "Thinking…"}</span>
              </div>
            </Show>
          </div>
          <div class="mt-3 flex flex-wrap gap-x-4 gap-y-1 text-[.8rem] text-mute">
            <Show when={layer() === "change"} fallback={<span><span class="inline-block w-2.5 h-2.5 rounded-sm align-middle mr-1.5" style={{ background: "#0d9488" }} />mean neuron activity at each pixel, this tick</span>}>
              <span><span class="inline-block w-2.5 h-2.5 rounded-sm align-middle mr-1.5" style={{ background: "#f59e0b" }} />where the path estimate changed at this tick</span>
              <span><span class="inline-block w-2.5 h-2.5 rounded-sm align-middle mr-1.5 opacity-50" style={{ background: "var(--accent)" }} />path estimate</span>
            </Show>
            <span><span class="inline-block w-4 h-1 rounded align-middle mr-1.5" style={{ background: "var(--accent)" }} />route walked on this tick's estimate (a hollow dot where it stops short)</span>
          </div>
        </div>

        <div class="flex flex-col gap-5 min-w-0">
          <div class="card flex flex-col gap-4">
            <div class="flex flex-wrap gap-2">
              <button class="btn btn-primary" disabled={!sets()} onClick={() => pickMaze(setName())}>New maze</button>
              <button class="btn" disabled={!out() || busy()} onClick={() => { setTick(0); setPlaying(true); }}>Replay ticks</button>
            </div>
            <div>
              <p class="eyebrow text-[.8rem]">Training seed</p>
              <div class="seg mt-2" role="group" aria-label="training seed">
                <For each={SEEDS}>{(s) => <button aria-pressed={seed() === s} onClick={() => pickSeed(s)}>{s}</button>}</For>
              </div>
            </div>
            <div>
              <p class="eyebrow text-[.8rem]">Size</p>
              <div class="seg mt-2" role="group" aria-label="maze size">
                <For each={SETS}>{(n) => <button aria-pressed={!custom() && setName() === n} onClick={() => pickMaze(n)}>{sideLabel(n)}</button>}</For>
              </div>
            </div>
            <div>
              <div class="flex items-center justify-between">
                <label class="eyebrow text-[.8rem]" for="tick">Tick</label>
                <button class="text-[.85rem] text-accent" disabled={!out()} onClick={() => { if (out() && tick() >= out()!.ticks - 1) setTick(0); setPlaying(!playing()); }}>
                  {playing() ? "Pause" : "Play"}
                </button>
              </div>
              <input id="tick" class="scrub mt-2" type="range" min="0" max={TICKS - 1} value={tick()} disabled={!out()}
                onInput={(e) => { setPlaying(false); setTick(+e.currentTarget.value); }} />
            </div>
            <div>
              <p class="eyebrow text-[.8rem]">Show</p>
              <div class="seg mt-2" role="group" aria-label="overlay">
                <button aria-pressed={layer() === "change"} onClick={() => setLayer("change")}>Estimate changes</button>
                <button aria-pressed={layer() === "activity"} onClick={() => setLayer("activity")}>Neuron activity</button>
              </div>
            </div>
            <label class="flex items-center gap-2 text-[.92rem] cursor-pointer select-none">
              <input type="checkbox" checked={drawMode()} onChange={(e) => setDrawMode(e.currentTarget.checked)} />
              Draw walls: click a square to add or remove a wall
            </label>
          </div>

          <div class="card">
            <p class="eyebrow text-[.8rem]">Its answer</p>
            <Show when={answerShown()} fallback={<div class="skel h-12 mt-2" />}>
              <Show when={reachable()} fallback={<p class="mt-2 text-[1.05rem] fade-in">No route exists in this maze.</p>}>
                <p class="mt-2 text-[1.05rem] fade-in">
                  <span class={answer()!.solved ? "ok font-600" : "miss font-600"}>{answer()!.solved ? "✓ Solved" : "✗ Not solved"}</span>
                  <span class="text-dim"> · the route on its most certain tick, {answer()!.tick + 1}</span>
                </p>
              </Show>
              <p class="mt-1 text-[.84rem] text-mute">Computed on your device in {(runMs() / 1000).toFixed(2)} s.</p>
              <Show when={custom()}><p class="mt-1 text-[.84rem] text-mute">Your maze is not in the measured set below.</p></Show>
            </Show>
          </div>
        </div>
      </div>

      <div class="mt-12 max-w-[760px]">
        <h2 class="text-[1.35rem] tracking-[-0.02em]">How often it solves the mazes this page offers</h2>
        <p class="mt-2 text-dim text-[.95rem] leading-relaxed">
          Every maze in each set, none seen in training. The answer for a budget is the route walked on the most certain tick within it. Each cell is the mean of the three training seeds, with seeds 0 / 1 / 2 below. The pre-registered budget is 4 ticks per side of the maze; 160 is the most we tested, and larger mazes are still improving there.
        </p>
        <div class="table-scroll mt-4">
        <table class="w-full text-[.95rem] tabular-nums">
          <thead>
            <tr class="text-left text-mute text-[.82rem] border-b border-line">
              <th class="py-2 font-500">Maze</th>
              <th class="py-2 pl-4 font-500 text-right">Mazes</th>
              <th class="py-2 pl-4 font-500 text-right">40 ticks</th>
              <th class="py-2 pl-4 font-500 text-right">4 per side (registered)</th>
              <th class="py-2 pl-4 font-500 text-right">160 (most tested)</th>
            </tr>
          </thead>
          <tbody>
            <For each={SETS}>
              {(n) => (
                <tr class="border-b border-line">
                  <td class="py-2">{sideLabel(n)}{n === "11s" ? " (trained size)" : ""}</td>
                  <td class="py-2 pl-4 text-right">{M[n].n.toLocaleString("en")}</td>
                  <For each={["40", String(4 * M[n].side), "160"]}>
                    {(t, i) => (
                      <td class="py-2 pl-4 text-right align-top">
                        <div class={i() === 1 ? "font-650" : "font-500"}>{pct(M[n].mean[t])}<Show when={i() === 1}><span class="text-mute text-[.72rem] font-400"> at {t}</span></Show></div>
                        <div class="text-[.72rem] text-mute whitespace-nowrap">
                          <For each={M[n].solve_by_seed}>
                            {(bs, i) => <>{i() ? " / " : ""}<span class={i() === seed() ? "text-dim underline underline-offset-2" : ""}>{(100 * bs[t]).toFixed(1)}</span></>}
                          </For>
                        </div>
                      </td>
                    )}
                  </For>
                </tr>
              )}
            </For>
          </tbody>
        </table>
        </div>
        <div class="mt-4 flex flex-col gap-2 text-[.86rem] text-mute leading-relaxed">
          <p>
            The model has {measured.model.params.toLocaleString("en")} weights and trained with 20 to 40 ticks; bigger mazes need more ticks than it trained with. The page opens on training seed 0, the first of the three; all three are here. The 11×11, 25×25 and 33×33 means are the results page's numbers; its 17×17 figure is a different set (start and goal 4 to 16 steps apart).
            {" "}The {sideLabel("11s")} mazes have start and goal 4 to 16 steps apart; the others any distance from 4.
          </p>
          <p>
            Measured with the same Rust code this page runs, compiled natively, by <span class="font-mono">maze_demo_export</span> in the SDK at {measured.sdk_commit.slice(0, 7)}; <span class="font-mono">scripts/measure-maze.ts</span> checks the WebAssembly build against it on every maze for every seed ({CHECKED.toLocaleString("en")} runs, {MISMATCHES} differences). The SDK commit and the script are not published yet. Full results:{" "}
            <A href="/research/results" class="text-accent underline underline-offset-4">Results</A>.
          </p>
          <Show when={trained}>
            <p><a href={trained!} class="text-accent underline underline-offset-4">See how it was trained →</a></p>
          </Show>
          <Show when={error()}><p class="miss">{error()}</p></Show>
        </div>
      </div>
    </section>
  );
}
