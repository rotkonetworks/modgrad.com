import { A } from "@solidjs/router";
import { For, Show, createMemo, createSignal, onMount } from "solid-js";
import { useDocMeta } from "@/lib/meta";
import ChessBoard from "@/demos/ChessBoard";
import { boardUrl, demoBySlug } from "@/demos/registry";
import { boardAt, heldPlies, loadStore, recall, type Arm, type Board, type GameMeta, type Store } from "./recall";
import measured from "./data/measured.json";
import movesUrl from "./data/moves.bin?url";
import anchorsUrl from "./data/anchors.bin?url";
import encoderUrl from "./data/encoder.bin?url";
import sketchUrl from "./data/sketch.bin?url";
import metaUrl from "./data/meta.json?url";
import cuesUrl from "./data/cues.json?url";

type Kind = "near" | "far";
type Cues = Record<Kind, [number, number][]>;

const pct = (x: number) => `${(100 * x).toFixed(1)}%`;
const who = (p: string) => p.slice(0, 7);
const R = measured.results;

const ARM_LABEL: Record<Arm, string> = {
  learned: "Learned key",
  raw: "Raw board",
  sketch: "Random key",
};
const ARM_NOTE: Record<Arm, string> = {
  learned: "4 positions a game, each as a trained 64-bit code",
  raw: "1 position a game, the 64 squares as they are",
  sketch: "the same 4 positions, each as a random 64-bit code",
};
const distLabel = (arm: Arm, d: number) => (arm === "raw" ? `${d} squares differ` : `${d} of 64 bits differ`);

async function fetchAll(onProgress: (done: number, total: number) => void) {
  const urls = [movesUrl, anchorsUrl, encoderUrl, sketchUrl, metaUrl, cuesUrl];
  const sizes = urls.map(() => 0);
  const got = urls.map(() => 0);
  const report = () => onProgress(got.reduce((a, b) => a + b, 0), Math.max(1, sizes.reduce((a, b) => a + b, 0)));
  const bufs = await Promise.all(
    urls.map(async (u, i) => {
      const r = await fetch(u);
      if (!r.ok) throw new Error(`${u}: ${r.status}`);
      sizes[i] = Number(r.headers.get("content-length") ?? 0);
      if (!r.body || !sizes[i]) {
        const b = await r.arrayBuffer();
        got[i] = sizes[i] = b.byteLength;
        report();
        return b;
      }
      const reader = r.body.getReader();
      const parts: Uint8Array[] = [];
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        parts.push(value);
        got[i] += value.byteLength;
        report();
      }
      const out = new Uint8Array(got[i]);
      let at = 0;
      for (const p of parts) {
        out.set(p, at);
        at += p.byteLength;
      }
      return out.buffer;
    }),
  );
  const text = (b: ArrayBuffer) => JSON.parse(new TextDecoder().decode(b));
  const store = loadStore({ moves: bufs[0], anchors: bufs[1], encoder: bufs[2], sketch: bufs[3], meta: text(bufs[4]) });
  return { store, cues: text(bufs[5]) as Cues };
}

function GameLine(props: { m: GameMeta; dim?: boolean }) {
  return (
    <span class={props.dim ? "text-mute" : ""}>
      <span class="font-mono">{who(props.m.white)}</span> <span class="text-mute">({props.m.whiteElo})</span> vs{" "}
      <span class="font-mono">{who(props.m.black)}</span> <span class="text-mute">({props.m.blackElo})</span>
    </span>
  );
}

function ArmPanel(props: { s: Store; arm: Arm; cue: Board; game: number; ply: number }) {
  const r = createMemo(() => recall(props.s, props.arm, props.cue));
  const named = createMemo(() => props.s.meta(r().named));
  const right = () => r().named === props.game;
  const nearest = createMemo(() => {
    const held = heldPlies(props.s, props.arm, props.game);
    return held.length ? Math.min(...held.map((a) => Math.abs(a - props.ply))) : null;
  });
  return (
    <div class="card flex flex-col gap-4 min-w-0">
      <div>
        <h3 class="text-[1.08rem] font-600">{ARM_LABEL[props.arm]}</h3>
        <p class="text-[.84rem] text-mute leading-snug">{ARM_NOTE[props.arm]} · 32 bytes</p>
      </div>
      <div class="fade-in" data-named={r().named}>
        <p class="text-[.8rem] eyebrow">It names</p>
        <p class="mt-1 text-[.98rem] leading-snug">
          <GameLine m={named()} />
        </p>
        <p class="text-[.88rem] text-dim mt-0.5">
          {named().date} · {named().event} {named().tc} · {named().result}
        </p>
        <p class="mt-2 text-[.9rem]">
          <span class={right() ? "ok font-600" : "miss font-600"}>{right() ? "✓ The right game" : "✗ Another game"}</span>
          <span class="text-mute"> · {r().votes} of 5 votes</span>
        </p>
      </div>
      <div>
        <p class="text-[.8rem] eyebrow">Its 5 nearest stored positions</p>
        <div class="mt-2 grid grid-cols-5 gap-1.5">
          <For each={r().hits}>
            {(h) => {
              const b = boardAt(props.s, h.game, h.ply);
              const diff = new Set<number>();
              for (let q = 0; q < 64; q++) if (b[q] !== props.cue[q]) diff.add(q);
              return (
                <div class="min-w-0" title={`${who(props.s.meta(h.game).white)} vs ${who(props.s.meta(h.game).black)}, after ${h.ply} half-moves; ${distLabel(props.arm, h.dist)}`}>
                  <div class={h.game === props.game ? "hit-true" : ""}>
                    <ChessBoard board={b} marks={diff} label={`stored position, ${distLabel(props.arm, h.dist)}`} />
                  </div>
                  <p class="mt-1 text-[.7rem] text-mute leading-tight tabular-nums truncate">{props.arm === "raw" ? `${h.dist} sq` : `${h.dist} bits`}</p>
                </div>
              );
            }}
          </For>
        </div>
        <p class="mt-2 text-[.78rem] text-mute leading-snug">
          Outlined: from the cue's game. Shaded squares differ from the cue.
          <Show when={nearest() !== null}> This memory's nearest position of the cue's game is {nearest()} half-moves away.</Show>
        </p>
      </div>
    </div>
  );
}

export default function Magnus() {
  useDocMeta(() => ({
    title: "The Magnus test",
    description: demoBySlug("magnus")!.description,
    path: "/demos/magnus",
  }));
  const [data, setData] = createSignal<{ store: Store; cues: Cues } | null>(null);
  const [progress, setProgress] = createSignal(0);
  const [error, setError] = createSignal<string | null>(null);
  const [kind, setKind] = createSignal<Kind>("far");
  const [base, setBase] = createSignal<Arm>("sketch");
  const [cueIdx, setCueIdx] = createSignal(0);
  const [ply, setPly] = createSignal<number | null>(null);

  const pick = (k: Kind) => {
    const n = data()?.cues[k].length ?? 2000;
    setCueIdx(Math.floor(Math.random() * n));
    setPly(null);
  };

  onMount(() => {
    fetchAll((d, t) => setProgress(d / t))
      .then((x) => {
        setData(x);
        pick(kind());
      })
      .catch((e) => setError(String(e)));
  });

  const cue = createMemo(() => {
    const d = data();
    if (!d) return null;
    const [g, p0] = d.cues[kind()][cueIdx()];
    const p = ply() ?? p0;
    return { g, p, p0, board: boardAt(d.store, g, p), meta: d.store.meta(g), plies: d.store.plies[g] };
  });

  const trained = boardUrl("magnus");

  return (
    <section class="container-page pt-12 pb-20 sm:pt-16">
      <A href="/demos" class="text-[.9rem] text-mute hover:text-dim">← Demos</A>
      <h1 class="mt-3 text-[clamp(1.9rem,4.6vw,2.9rem)] leading-[1.06] font-650 tracking-[-0.03em]">The Magnus test</h1>
      <p class="mt-4 text-[1.06rem] text-dim max-w-[62ch] leading-relaxed">
        Can a memory name a game from one position? This memory holds 10,000 Lichess games in 32 bytes each. Show it a position and it names the game it came from: who played, when, and how it ended.
      </p>

      <div class="mt-8 flex flex-wrap items-center gap-x-5 gap-y-3">
        <div class="seg" role="group" aria-label="How far the position is from the raw store's kept board">
          <button aria-pressed={kind() === "near"} onClick={() => { setKind("near"); pick("near"); }}>Near: 1–4</button>
          <button aria-pressed={kind() === "far"} onClick={() => { setKind("far"); pick("far"); }}>Far: 15–30</button>
        </div>
        <button class="btn" disabled={!data()} onClick={() => pick(kind())}>New position</button>
        <div class="seg" role="group" aria-label="Compare against">
          <span class="px-3 py-[.42rem] text-[.85rem] text-mute">vs</span>
          <button aria-pressed={base() === "sketch"} onClick={() => setBase("sketch")}>Random key</button>
          <button aria-pressed={base() === "raw"} onClick={() => setBase("raw")}>Raw board</button>
        </div>
      </div>
      <p class="mt-3 text-[.86rem] text-mute max-w-[70ch]">
        {kind() === "near"
          ? "A position 1–4 half-moves from one of the game's stored positions."
          : `A position 15–30 half-moves from the one position the raw store keeps for the game. The learned key keeps four, so its nearest is about ${Math.round(measured.far_mean_plies_to_nearest_kept.learned)} half-moves away; the random key, with the same four, shows how much of the gap that alone explains.`}
      </p>

      <Show when={error()}>
        <p class="mt-8 miss">Could not load the store: {error()}</p>
      </Show>

      <div class="mt-8 grid gap-6 lg:grid-cols-[minmax(0,0.9fr)_minmax(0,1fr)_minmax(0,1fr)] items-start">
        <div class="card flex flex-col gap-4 min-w-0">
          <div>
            <h3 class="text-[1.08rem] font-600">The cue</h3>
            <p class="text-[.84rem] text-mute leading-snug">
              <Show when={cue()} fallback="Loading the store…">
                {ply() === null || ply() === cue()!.p0 ? `Test position, ${kind()}` : "Your position"} · after {cue()!.p} half-moves
              </Show>
            </p>
          </div>
          <Show
            when={cue()}
            fallback={
              <div>
                <div class="skel w-full aspect-square" />
                <div class="mt-3 h-1.5 rounded bg-panel overflow-hidden">
                  <div class="h-full bg-[var(--accent)] transition-[width] duration-200" style={{ width: `${Math.round(progress() * 100)}%` }} />
                </div>
                <p class="mt-2 text-[.8rem] text-mute tabular-nums">Loading the memory and the encoder: {Math.round(progress() * 100)}%</p>
              </div>
            }
          >
            <ChessBoard board={cue()!.board} coords label="the cue position" />
            <div>
              <label class="text-[.8rem] eyebrow" for="ply">Step through this game</label>
              <input
                id="ply"
                class="scrub mt-2"
                type="range"
                min="10"
                max={cue()!.plies - 1}
                value={cue()!.p}
                onInput={(e) => setPly(+e.currentTarget.value)}
              />
            </div>
            <div class="text-[.9rem] leading-relaxed border-t border-line pt-3">
              <p class="eyebrow text-[.8rem]">The cue's game</p>
              <p class="mt-1"><GameLine m={cue()!.meta} /></p>
              <p class="text-dim text-[.88rem]">
                {cue()!.meta.date} {cue()!.meta.time} UTC · {cue()!.meta.event} {cue()!.meta.tc} · {cue()!.meta.result}
              </p>
            </div>
          </Show>
        </div>

        <Show when={data() && cue()} fallback={<><div class="card skel min-h-[22rem]" /><div class="card skel min-h-[22rem]" /></>}>
          <ArmPanel s={data()!.store} arm="learned" cue={cue()!.board} game={cue()!.g} ply={cue()!.p} />
          <ArmPanel s={data()!.store} arm={base()} cue={cue()!.board} game={cue()!.g} ply={cue()!.p} />
        </Show>
      </div>

      <div class="mt-12 max-w-[760px]">
        <h2 class="text-[1.35rem] tracking-[-0.02em]">How often it names the right game</h2>
        <p class="mt-2 text-dim text-[.95rem] leading-relaxed">
          All {R.near.cues.toLocaleString("en")} near and {R.far.cues.toLocaleString("en")} far test positions, with the code on this page and the files it loads.
        </p>
        <table class="mt-4 w-full text-[.95rem] tabular-nums">
          <thead>
            <tr class="text-left text-mute text-[.82rem] border-b border-line">
              <th class="py-2 font-500">Memory, 32 bytes a game</th>
              <th class="py-2 font-500 text-right">Near</th>
              <th class="py-2 font-500 text-right">Far</th>
            </tr>
          </thead>
          <tbody>
            <For each={[["learned", R.near.arms.learned, R.far.arms.learned], ["sketch", R.near.arms.sketch, R.far.arms.sketch], ["raw", R.near.arms.raw, R.far.arms.raw]] as const}>
              {([arm, n, f]) => (
                <tr class="border-b border-line">
                  <td class="py-2">{ARM_LABEL[arm]}</td>
                  <td class="py-2 text-right">{pct(n.right_game)}</td>
                  <td class="py-2 text-right font-600">{pct(f.right_game)}</td>
                </tr>
              )}
            </For>
          </tbody>
        </table>
        <div class="mt-4 flex flex-col gap-2 text-[.86rem] text-mute leading-relaxed">
          <p>
            Chance is 1 in 10,000. The encoder (426,560 weights, 1.7 MB) is shared by all games and not counted in the 32 bytes. It was trained on other games from the same month, never on these.
          </p>
          <p>
            This is the smaller of the two stores in the pre-registered test (100,000 games do not fit in a page), at 32 bytes a game, with the encoder from the first training seed; with 100,000 games the learned key's accuracy is lower: 0.745 against 0.866 on the pre-registered measure, which picks a far position's player out of 8 candidates (at this store of 10,000 games: learned key 0.866, random codes 0.595, raw boards 0.379). The other settings are in the results.
          </p>
          <p>
            Data: the Lichess open database, January 2013 (CC0). Player names are replaced by keyed hashes. "Magnus" names the idea; the players are anonymous Lichess players.
          </p>
          <p>
            Measured by <span class="font-mono">scripts/measure-magnus.ts</span> on {measured.measured}; the export is <span class="font-mono">magnus_export</span> in the SDK at {measured.sdk_commit.slice(0, 7)} (the script and that SDK commit are not published yet). The pre-registered test and its full results:{" "}
            <A href="/research/results" class="text-accent underline underline-offset-4">Results</A>.
          </p>
          <Show when={trained}>
            <p><a href={trained!} class="text-accent underline underline-offset-4">See how it was trained →</a></p>
          </Show>
        </div>
      </div>
    </section>
  );
}
