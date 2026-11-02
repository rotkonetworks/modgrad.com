import { A } from "@solidjs/router";
import { For, Show, createMemo, createSignal, onMount } from "solid-js";
import { useDocMeta } from "@/lib/meta";
import ChessBoard from "@/demos/ChessBoard";
import { NEURONS_WIP, boardUrl, demoBySlug } from "@/demos/registry";
import measured from "./data/measured.json";
import dataUrl from "./data/neurons.json?url";

type Ex = { i: string; v: number };
type Growth = {
  ck: string; step: number; top: Ex[]; bot: Ex[];
  hist: { min: number; max: number; counts: number[] };
  sink: number; regimes: [number, number, number, number] | null; auroc: number;
};
type Card = {
  neuron: number; why: string; feature: string; headline: string; auroc: number; direction: "higher" | "lower";
  near_miss: { pairs: number; on_side: number | null; pass: boolean; shown: { fit: string; fit_v: number; miss: string; miss_v: number }[] };
  growth: Growth[];
};
type Pos = { fen: string; move: string; side: string; fullmove: number };
type Data = { positions: Record<string, Pos>; cards: Card[] };

const CODES: Record<string, number> = { P: 1, N: 2, B: 3, R: 4, Q: 5, K: 6, p: 7, n: 8, b: 9, r: 10, q: 11, k: 12 };
function fenBoard(fen: string): Uint8Array {
  const b = new Uint8Array(64);
  fen.split("/").forEach((row, ri) => {
    let f = 0;
    for (const ch of row) {
      if (/\d/.test(ch)) f += +ch;
      else b[(7 - ri) * 8 + f++] = CODES[ch] ?? 0;
    }
  });
  return b;
}
const pct = (x: number) => `${(100 * x).toFixed(1)}%`;
const fmt = (v: number) => (v >= 0 ? "+" : "−") + Math.abs(v).toFixed(2);
const WHY: Record<string, string> = {
  tuned: "",
  sink: "The sink: this neuron carries the largest share of the layer's squared activity.",
  "double-negative": "Most often in the double-negative regime: its gate and value are both negative.",
};

function Pos(props: { d: Data; id: string; v: number; size?: string }) {
  const p = () => props.d.positions[props.id];
  return (
    <figure class="min-w-0">
      <ChessBoard board={fenBoard(p().fen)} label={`position, neuron value ${props.v.toFixed(2)}`} />
      <figcaption class="mt-1 text-[.72rem] text-mute leading-tight tabular-nums">
        <span class="text-base font-600">{fmt(props.v)}</span> · {p().side === "white" ? "W" : "B"} {p().fullmove} · next {p().move}
      </figcaption>
    </figure>
  );
}

function Histogram(props: { g: Growth }) {
  const max = () => Math.max(...props.g.hist.counts);
  const zeroAt = () => {
    const { min, max } = props.g.hist;
    return min < 0 && max > 0 ? (-min / (max - min)) * 100 : null;
  };
  return (
    <div>
      <div class="relative h-24 flex items-end gap-[2px]" role="img" aria-label="histogram of the neuron's values over all held-out positions">
        <For each={props.g.hist.counts}>
          {(c) => <div class="flex-1 rounded-t-[2px] bg-[var(--accent)] opacity-80" style={{ height: `${(100 * c) / max()}%`, "min-height": c ? "1px" : "0" }} title={`${c} positions`} />}
        </For>
        <Show when={zeroAt() !== null}>
          <div class="absolute top-0 bottom-0 w-px bg-[var(--text-mute)]" style={{ left: `${zeroAt()}%` }} />
        </Show>
      </div>
      <div class="mt-1 relative flex justify-between text-[.72rem] text-mute tabular-nums">
        <span>{props.g.hist.min.toFixed(2)}</span>
        {/* The 0 label sits under the zero line; hidden when it would collide with an end label. */}
        <Show when={zeroAt() !== null && zeroAt()! > 12 && zeroAt()! < 88}>
          <span class="absolute top-0 -translate-x-1/2" style={{ left: `${zeroAt()}%` }}>0</span>
        </Show>
        <span>{props.g.hist.max.toFixed(2)}</span>
      </div>
    </div>
  );
}

export default function Neurons() {
  useDocMeta(() => ({
    title: "What a chess neuron sees",
    description: demoBySlug("neurons")!.description,
    path: "/demos/neurons",
  }));
  const [data, setData] = createSignal<Data | null>(null);
  const [sel, setSel] = createSignal(0);
  const [ck, setCk] = createSignal(measured.checkpoints.length - 1);
  onMount(() => {
    fetch(dataUrl).then((r) => r.json()).then(setData);
  });
  const card = createMemo(() => data()?.cards[sel()] ?? null);
  const g = createMemo(() => card()?.growth[ck()] ?? null);
  const trained = boardUrl("neurons");
  const R = ["gate +, value +", "gate +, value −", "gate −, value +", "gate −, value −"];

  return (
    <section class="container-page pt-12 pb-20 sm:pt-16">
      <A href="/demos" class="text-[.9rem] text-mute hover:text-dim">← Demos</A>
      <p role="note" class="mt-4 card miss text-[.95rem] font-600 max-w-[66ch]">{NEURONS_WIP}</p>
      <h1 class="mt-5 text-[clamp(1.9rem,4.6vw,2.9rem)] leading-[1.06] font-650 tracking-[-0.03em]">What a chess neuron sees</h1>
      <p class="mt-4 text-[1.06rem] text-dim max-w-[66ch] leading-relaxed">
        A small CTM with {measured.neurons} neurons, trained to imitate a simple chess player. It picks that player's move {pct(measured.final_match)} of the time (chance {pct(measured.match_chance)}). For twelve of its neurons: the positions that push each one up and down, how that changed over training, and whether a one-line description of it survives a near-miss check.
      </p>

      <div class="mt-8 flex flex-wrap gap-2" role="tablist" aria-label="neurons">
        <For each={measured.cards}>
          {(c, i) => (
            <button
              role="tab"
              aria-selected={sel() === i()}
              class={`chip ${sel() === i() ? "!bg-[var(--text)] !text-[var(--bg)]" : ""}`}
              onClick={() => setSel(i())}
            >
              n{c.neuron}
              <span class={c.pass ? "ok" : "miss"}>{c.pass ? " ✓" : " ✗"}</span>
            </button>
          )}
        </For>
      </div>

      <Show when={card() && g()} fallback={<div class="mt-6 card skel min-h-[30rem]" />}>
        <article class="mt-6 card flex flex-col gap-7 fade-in">
          <header>
            <p class="eyebrow">neuron {card()!.neuron}</p>
            <h2 class="mt-2 text-[1.35rem] leading-snug tracking-[-0.015em]">{card()!.headline}.</h2>
            <p class="mt-2 text-[.9rem] text-dim max-w-[70ch]">
              Over all {measured.positions.toLocaleString("en")} held-out positions, a random position with that property {card()!.direction === "higher" ? "beats" : "loses to"} one without it {pct(card()!.direction === "higher" ? card()!.auroc : 1 - card()!.auroc)} of the time (AUROC {card()!.auroc.toFixed(3)}).
              <Show when={WHY[card()!.why]}> {WHY[card()!.why]}</Show>
            </p>
            <p class="mt-2 text-[.92rem]">
              <span class={card()!.near_miss.pass ? "ok font-600" : "miss font-600"}>
                {card()!.near_miss.pass ? "✓ Survives the near-miss check" : "✗ The headline fails the near-miss check"}
              </span>
              <span class="text-dim">
                {" "}· one ply apart in the same game, the neuron is on the headline's side in {pct(card()!.near_miss.on_side ?? 0)} of {card()!.near_miss.pairs.toLocaleString("en")} pairs (pass: {pct(measured.pass_threshold)}).
              </span>
            </p>
          </header>

          <div>
            <div class="flex flex-wrap items-baseline justify-between gap-2">
              <p class="eyebrow">During training</p>
              <p class="text-[.84rem] text-mute tabular-nums">
                step {g()!.step.toLocaleString("en")} · moves matched {pct((measured.eval_match_by_checkpoint as Record<string, number>)[String(g()!.step)])} · AUROC {g()!.auroc.toFixed(3)}
              </p>
            </div>
            <div class="mt-3 grid grid-cols-8 gap-1.5 sm:gap-2">
              <For each={card()!.growth}>
                {(gg, i) => (
                  <button
                    class={`min-w-0 text-left rounded p-0.5 sm:p-1 border ${ck() === i() ? "border-[var(--accent)]" : "border-transparent"}`}
                    onClick={() => setCk(i())}
                    aria-label={`checkpoint at step ${gg.step}`}
                  >
                    <ChessBoard board={fenBoard(data()!.positions[gg.top[0].i].fen)} label="its top position at this checkpoint" />
                    <div class="mt-0.5 sm:mt-1"><ChessBoard board={fenBoard(data()!.positions[gg.bot[0].i].fen)} label="its bottom position at this checkpoint" /></div>
                    <p class="mt-1 text-[.66rem] text-mute tabular-nums text-center">{gg.step / 1000}k</p>
                  </button>
                )}
              </For>
            </div>
            <p class="mt-2 text-[.78rem] text-mute">Top row: its highest position at each checkpoint; bottom row: its lowest. Pick one to see it below.</p>
          </div>

          <div class="grid gap-6 md:grid-cols-2">
            <div>
              <p class="eyebrow">Highest at step {g()!.step / 1000}k</p>
              <div class="mt-3 grid grid-cols-4 gap-2">
                <For each={g()!.top}>{(e) => <Pos d={data()!} id={e.i} v={e.v} />}</For>
              </div>
            </div>
            <div>
              <p class="eyebrow">Lowest at step {g()!.step / 1000}k</p>
              <div class="mt-3 grid grid-cols-4 gap-2">
                <For each={g()!.bot}>{(e) => <Pos d={data()!} id={e.i} v={e.v} />}</For>
              </div>
            </div>
          </div>

          <div class="grid gap-6 md:grid-cols-[minmax(0,1.3fr)_minmax(0,1fr)]">
            <div>
              <p class="eyebrow">Its values over all held-out positions</p>
              <div class="mt-3"><Histogram g={g()!} /></div>
            </div>
            <dl class="text-[.9rem] grid grid-cols-[auto_1fr] gap-x-4 gap-y-1.5 content-start tabular-nums">
              <dt class="text-mute">Sink share</dt>
              <dd>{pct(g()!.sink)} <span class="text-mute">of the layer's squared activity, on average</span></dd>
              <Show when={g()!.regimes}>
                <For each={g()!.regimes!}>
                  {(c, i) => (
                    <>
                      <dt class="text-mute">{R[i()]}</dt>
                      <dd>{c.toLocaleString("en")} positions</dd>
                    </>
                  )}
                </For>
              </Show>
            </dl>
          </div>

          <div>
            <p class="eyebrow">Near misses: fits the headline, then one ply away where it does not</p>
            <div class="mt-3 grid gap-4 sm:grid-cols-3">
              <For each={card()!.near_miss.shown}>
                {(s) => (
                  <div class="grid grid-cols-2 gap-2">
                    <Pos d={data()!} id={s.fit} v={s.fit_v} />
                    <Pos d={data()!} id={s.miss} v={s.miss_v} />
                  </div>
                )}
              </For>
            </div>
            <p class="mt-2 text-[.78rem] text-mute">Each pair: left fits the headline, right is the near miss. Pairs drawn at random with a fixed seed, final checkpoint.</p>
          </div>
        </article>
      </Show>

      <div class="mt-10 max-w-[760px] flex flex-col gap-2 text-[.86rem] text-mute leading-relaxed">
        <p>
          The property list was chosen after an exploratory look at which properties the neurons correlate with; the selection rule and the near-miss bar (0.75) were then fixed before any near-miss result was computed. This is not a pre-registered test. The rule: for each neuron, the listed property that best separates its values; at most two neurons per property, the ten clearest, plus the sink and the neuron most often in the double-negative regime. Training seed 0, the first of three, at its final checkpoint.
        </p>
        <p>
          None of the twelve headlines needs to hold: they are the single property, from the list above, that best separates each neuron's values. The positions are the model's {measured.positions.toLocaleString("en")} held-out ones; "next" is the move the imitated player made, which the model does not see.
        </p>
        <p>
          We also tested whether neurons grow toward related inputs during training; they did not, by our pre-registered bar (
          <A href="/research/results" class="text-accent underline underline-offset-4">T-growth and T-growth2</A>).
          The card format follows Goodfire's{" "}
          <a href="https://already-clean.goodfire.com/" class="text-accent underline underline-offset-4" rel="noopener">Neural Networks Are Already Clean</a>.
        </p>
        <p>
          Built by <span class="font-mono">scripts/build-neurons-data.py</span> from the SDK's per-neuron export (<span class="font-mono">episodes inspect</span>, at {measured.sdk_commit.slice(0, 7)}). The script and that SDK commit are not published yet.
        </p>
        <Show when={trained}>
          <p><a href={trained!} class="text-accent underline underline-offset-4">See how it was trained →</a></p>
        </Show>
      </div>
    </section>
  );
}
