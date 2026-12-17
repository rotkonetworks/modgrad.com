// Interactive figures of /research/already-clean. Loaded as its own chunk when a figure
// slot nears the viewport (src/pages/Docs.tsx). All data comes from ./data/*.json, written
// by scripts/build-already-clean-data.py from the SDK's recorded results.
import { For, Show, createSignal, onCleanup, onMount, type JSX } from "solid-js";
import { render } from "solid-js/web";
import ChessBoard from "@/demos/ChessBoard";
import growthData from "./data/growth.json";
import tgrowthData from "./data/tgrowth.json";
import sinkData from "./data/sink.json";
import mazeData from "./data/maze.json";
import "./figures.css";

const FIGURES: Record<string, () => JSX.Element> = {
  growth: GrowthStrip,
  "t-growth": TGrowthChart,
  sink: SinkChart,
  maze: MazeChart,
};

export function mountFigure(name: string, slot: HTMLElement): () => void {
  const F = FIGURES[name];
  if (!F) return () => {};
  slot.textContent = "";
  slot.style.minHeight = "";
  return render(() => <F />, slot);
}

const SERIES = ["var(--s1)", "var(--s2)", "var(--s3)"];
const pct = (x: number, d = 1) => `${(x * 100).toFixed(d)}%`;

/** Width of an element, kept current: charts draw at real pixels so text stays legible at 390px. */
function useWidth(initial = 640): [() => number, (el: HTMLElement) => void] {
  const [w, setW] = createSignal(initial);
  const ref = (el: HTMLElement) => {
    onMount(() => {
      setW(el.clientWidth || initial);
      const ro = new ResizeObserver(() => setW(el.clientWidth || initial));
      ro.observe(el);
      onCleanup(() => ro.disconnect());
    });
  };
  return [w, ref];
}

// ---------------------------------------------------------------------------------------------
// Figure 1: growth strip (T-growth2 seed 0)
// ---------------------------------------------------------------------------------------------
const PIECE = "PNBRQKpnbrqk";
function fenBoard(fen: string): Uint8Array {
  const b = new Uint8Array(64);
  fen
    .split(" ")[0]
    .split("/")
    .forEach((row, i) => {
      const rank = 7 - i;
      let f = 0;
      for (const ch of row) {
        if (ch >= "1" && ch <= "8") f += Number(ch);
        else b[rank * 8 + f++] = PIECE.indexOf(ch) + 1;
      }
    });
  return b;
}
const sqIdx = (s: string) => (s.charCodeAt(0) - 97) + (Number(s[1]) - 1) * 8;
/** The teacher's move (UCI, real board frame) as the two squares to mark. */
const moveSquares = (uci: string) => new Set([sqIdx(uci.slice(0, 2)), sqIdx(uci.slice(2, 4))]);

function GrowthStrip() {
  const g = growthData;
  const [ni, setNi] = createSignal(0);
  const [ci, setCi] = createSignal(g.neurons[0].checkpoints.length - 1);
  const n = () => g.neurons[ni()];
  const c = () => n().checkpoints[ci()];
  return (
    <div class="fig-box">
      <div class="fig-row" role="group" aria-label="Neuron">
        <For each={g.neurons}>
          {(x, i) => (
            <button class="fig-btn" aria-pressed={ni() === i()} onClick={() => setNi(i())}>
              n{x.neuron} · {x.role}
            </button>
          )}
        </For>
      </div>
      <div class="fig-readout">
        n{n().neuron}: p = {n().p.toFixed(3)} ({n().pass ? "passes" : "fails"} at 0.05); own Jaccard {n().own.toFixed(3)} vs
        control {n().ctrl.toFixed(3)}; {n().new_total} new top-64 members over 7 transitions.
      </div>
      <label class="sub" for="growth-ck">
        Step {c().step.toLocaleString("en-US")}: top {g.top} of 64 by activation
      </label>
      <input
        id="growth-ck"
        type="range"
        min="0"
        max={n().checkpoints.length - 1}
        value={ci()}
        onInput={(e) => setCi(Number(e.currentTarget.value))}
        aria-valuetext={`step ${c().step}`}
      />
      <div class="boards">
        <For each={c().top}>
          {(t) => (
            <div>
              <ChessBoard
                board={fenBoard(t.fen)}
                marks={moveSquares(t.uci)}
                label={`${t.fen}, teacher move ${t.uci}`}
              />
              <div class="board-cap">
                <span>
                  {t.fen.split(" ")[1] === "w" ? "W" : "B"} {t.uci} {t.value.toFixed(2)}
                </span>
                <Show when={t.new}>
                  <span class="tag-new">new</span>
                </Show>
              </div>
            </div>
          )}
        </For>
      </div>
      <div class="strip" role="group" aria-label="Checkpoints">
        <For each={n().checkpoints}>
          {(k, i) => (
            <button aria-pressed={ci() === i()} onClick={() => setCi(i())} title={`step ${k.step}`}>
              {k.step / 1000}k
              <b>{k.new_in_64 == null ? "–" : k.new_in_64}</b>
              ph {k.phase_mean.toFixed(1)}
            </button>
          )}
        </For>
      </div>
      <div class="fig-legend">
        <span>
          per checkpoint: <b>new</b> = top-64 members not in the previous checkpoint's top 64; ph = mean material phase of
          the top 64 (0 bare, 24 full; all positions {g.all_phase})
        </span>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------------------------
// Figure 2: T-growth and T-growth2 pass rate against the pre-registered rule
// ---------------------------------------------------------------------------------------------
function TGrowthChart() {
  const d = tgrowthData;
  const [w, ref] = useWidth();
  const [hover, setHover] = createSignal<string | null>(null);
  const rows = d.runs.flatMap((r) => r.seeds.map((s) => ({ run: r.run, sec: r.secondary, primary: r.primary, ...s })));
  const L = () => (w() < 480 ? 92 : 120);
  const R = 22;
  const rowH = 30;
  const top = 26;
  const H = top + rows.length * rowH + 34;
  const x = (v: number) => L() + v * (w() - L() - R);
  const ticks = [0, 0.25, 0.5, 0.8, 1];
  return (
    <div class="fig-box" ref={ref}>
      <svg width={w()} height={H} role="img" aria-label="Share of neurons passing, per run and seed, against the YES and NO lines">
        <rect x={x(0)} y={top - 6} width={x(0.5) - x(0)} height={rows.length * rowH + 4} fill="var(--zone-no)" />
        <rect x={x(0.8)} y={top - 6} width={x(1) - x(0.8)} height={rows.length * rowH + 4} fill="var(--zone-yes)" />
        <text x={x(0.25)} y={14} font-size="11" text-anchor="middle" fill="var(--text-mute)">NO (≤ 50%)</text>
        <text x={x(0.65)} y={14} font-size="11" text-anchor="middle" fill="var(--text-mute)">inconclusive</text>
        <text x={x(0.9)} y={14} font-size="11" text-anchor="middle" fill="var(--text-mute)">YES</text>
        <line x1={x(0.05)} x2={x(0.05)} y1={top - 6} y2={top + rows.length * rowH - 2} stroke="var(--text-mute)" stroke-dasharray="2 3" />
        <For each={rows}>
          {(r, i) => {
            const y = top + i() * rowH + 10;
            const key = `${r.run} seed ${r.seed}`;
            const tip =
              `${key}: primary ${r.pass}/${r.eligible} pass (${pct(r.pass_frac)}), ${r.verdict}; own ${r.own.toFixed(3)} vs control ${r.ctrl.toFixed(3)}; ` +
              `${r.sec} (secondary, not in the verdict) ${r.sec_pass}/${r.eligible} (${pct(r.sec_frac)})`;
            return (
              <g
                tabindex="0"
                onMouseEnter={() => setHover(tip)}
                onFocus={() => setHover(tip)}
                onClick={() => setHover(tip)}
                style={{ cursor: "default", outline: "none" }}
              >
                <rect x="0" y={y - 12} width={w()} height={rowH - 2} fill="transparent" />
                <text x={L() - 8} y={y + 4} font-size="11.5" text-anchor="end" fill="var(--text-dim)">
                  {r.run} s{r.seed}
                </text>
                <rect x={x(0)} y={y - 5} width={Math.max(0, x(r.pass_frac) - x(0))} height="10" rx="2" fill={r.run === "T-growth" ? "var(--s1)" : "var(--s2)"} />
                <circle cx={x(r.sec_frac)} cy={y} r="4.5" fill="var(--bg-card)" stroke="var(--text)" stroke-width="1.5" />
                <text x={x(r.pass_frac) - 4} y={y + 3.5} font-size="9.5" text-anchor="end" fill="#fff" font-weight="600">
                  {Math.round(r.pass_frac * 100)}
                </text>
              </g>
            );
          }}
        </For>
        <For each={ticks}>
          {(t) => (
            <text x={x(t)} y={H - 16} font-size="10.5" text-anchor="middle" fill="var(--text-mute)">
              {t * 100}%
            </text>
          )}
        </For>
        <text x={x(0.05) + 3} y={H - 4} font-size="10" fill="var(--text-mute)">≈5% by chance</text>
      </svg>
      <div class="fig-legend">
        <span><i style={{ background: "var(--s1)" }} />T-growth: move geometry (primary)</span>
        <span><i style={{ background: "var(--s2)" }} />T-growth2: board Jaccard (primary)</span>
        <span><i style={{ background: "transparent", border: "1.5px solid var(--text)", "border-radius": "50%" }} />secondary: exact move / game phase</span>
      </div>
      <div class="fig-readout" aria-live="polite">{hover() ?? "Hover or tap a row for its numbers."}</div>
    </div>
  );
}

// ---------------------------------------------------------------------------------------------
// Figure 3: z sink share over checkpoints, two runs, three seeds each
// ---------------------------------------------------------------------------------------------
function SinkPanel(props: { run: (typeof sinkData.runs)[number]; setHover: (s: string) => void }) {
  const [w, ref] = useWidth(300);
  const H = 190;
  const L = 34, R = 12, T = 10, B = 26;
  const steps = props.run.seeds[0].points.map((p) => p.step);
  const xmax = Math.max(...steps);
  const x = (s: number) => L + (s / xmax) * (w() - L - R);
  const y = (v: number) => T + (1 - v / 0.7) * (H - T - B);
  return (
    <div ref={ref}>
      <div class="sub">{props.run.run} ({(xmax / 1000).toFixed(0)}k steps)</div>
      <svg width={w()} height={H} role="img" aria-label={`${props.run.run}: share of squared z in its largest coordinate, by checkpoint and seed`}>
        <For each={[0, 0.2, 0.4, 0.6]}>
          {(v) => (
            <>
              <line x1={L} x2={w() - R} y1={y(v)} y2={y(v)} stroke="var(--line)" />
              <text x={L - 5} y={y(v) + 3.5} font-size="10" text-anchor="end" fill="var(--text-mute)">{v * 100}%</text>
            </>
          )}
        </For>
        <For each={[0, xmax / 2, xmax]}>
          {(s) => (
            <text x={x(s)} y={H - 8} font-size="10" text-anchor="middle" fill="var(--text-mute)">{s / 1000}k</text>
          )}
        </For>
        <For each={props.run.seeds}>
          {(sd, i) => (
            <>
              <polyline
                points={sd.points.map((p) => `${x(p.step)},${y(p.share)}`).join(" ")}
                fill="none"
                stroke={SERIES[i()]}
                stroke-width="2"
              />
              <For each={sd.points}>
                {(p) => {
                  const tip = `${props.run.run} seed ${sd.seed}, step ${p.step}: coordinate n${p.coord} carries ${pct(p.share)} of squared z`;
                  return (
                    <g tabindex="0" onMouseEnter={() => props.setHover(tip)} onFocus={() => props.setHover(tip)} onClick={() => props.setHover(tip)} style={{ outline: "none" }}>
                      <circle cx={x(p.step)} cy={y(p.share)} r="11" fill="transparent" />
                      <circle cx={x(p.step)} cy={y(p.share)} r="3.5" fill={SERIES[i()]} stroke="var(--bg-card)" stroke-width="1.5" />
                    </g>
                  );
                }}
              </For>
            </>
          )}
        </For>
      </svg>
    </div>
  );
}

function SinkChart() {
  const [hover, setHover] = createSignal<string | null>(null);
  return (
    <div class="fig-box">
      <div class="two">
        <For each={sinkData.runs}>{(r) => <SinkPanel run={r} setHover={setHover} />}</For>
      </div>
      <div class="fig-legend">
        <For each={[0, 1, 2]}>{(i) => <span><i style={{ background: SERIES[i] }} />seed {i}</span>}</For>
      </div>
      <div class="fig-readout" aria-live="polite">{hover() ?? "Hover or tap a point for the coordinate that carries the sink."}</div>
    </div>
  );
}

// ---------------------------------------------------------------------------------------------
// Figure 4: walk-solve on S2's held-out mazes: M-cmp, M-cmp2, S2
// ---------------------------------------------------------------------------------------------
function MazeChart() {
  const d = mazeData;
  const [w, ref] = useWidth();
  const [hover, setHover] = createSignal<string | null>(null);
  const H = 230;
  const L = 36, R = 8, T = 12, B = 28;
  const groupW = () => (w() - L - R) / d.sets.length;
  const barW = () => Math.min(34, (groupW() - 14) / 3 - 2);
  const y = (v: number) => T + (1 - v / 100) * (H - T - B);
  const bx = (g: number, a: number) => L + g * groupW() + (groupW() - 3 * barW() - 4) / 2 + a * (barW() + 2);
  return (
    <div class="fig-box" ref={ref}>
      <svg width={w()} height={H} role="img" aria-label="Walk-solve percent by maze size for the three arms">
        <For each={[0, 25, 50, 75, 100]}>
          {(v) => (
            <>
              <line x1={L} x2={w() - R} y1={y(v)} y2={y(v)} stroke="var(--line)" />
              <text x={L - 5} y={y(v) + 3.5} font-size="10" text-anchor="end" fill="var(--text-mute)">{v}</text>
            </>
          )}
        </For>
        <line x1={bx(0, 0) - 3} x2={bx(0, 2) + barW() + 3} y1={y(d.bar_11)} y2={y(d.bar_11)} stroke="var(--text)" stroke-dasharray="4 3" />
        <For each={d.labels}>
          {(lab, g) => (
            <>
              <text x={L + g() * groupW() + groupW() / 2} y={H - 9} font-size="11" text-anchor="middle" fill="var(--text-dim)">{lab}</text>
              <For each={d.arms}>
                {(arm, a) => {
                  const v = arm.mean[g()];
                  const tip = `${arm.name} (${arm.desc}, ${arm.params.toLocaleString("en-US")} params), ${lab}: ${v}% mean; seeds ${arm.seeds[g()].join(", ")}`;
                  return (
                    <g tabindex="0" onMouseEnter={() => setHover(tip)} onFocus={() => setHover(tip)} onClick={() => setHover(tip)} style={{ outline: "none" }}>
                      <rect x={bx(g(), a())} y={T} width={barW()} height={H - T - B} fill="transparent" />
                      <rect x={bx(g(), a())} y={y(v)} width={barW()} height={Math.max(1, y(0) - y(v))} rx="2" fill={SERIES[a()]} />
                      <For each={arm.seeds[g()]}>
                        {(s) => <circle cx={bx(g(), a()) + barW() / 2} cy={y(s)} r="2" fill="var(--text)" opacity="0.55" />}
                      </For>
                    </g>
                  );
                }}
              </For>
            </>
          )}
        </For>
        <text x={bx(0, 2) + barW() + 5} y={y(d.bar_11) + 3.5} font-size="10" fill="var(--text)">89.4 bar</text>
      </svg>
      <div class="fig-legend">
        <For each={d.arms}>{(a, i) => <span><i style={{ background: SERIES[i()] }} />{a.name}: {a.desc}</span>}</For>
      </div>
      <div class="fig-readout" aria-live="polite">{hover() ?? "Hover or tap a bar for its seeds. Dots are single seeds."}</div>
    </div>
  );
}
