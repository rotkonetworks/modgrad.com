import { For, Show, createSignal, onMount } from "solid-js";
import { track } from "@/data/landing";

/** One public board as GET app.modgrad.com/api/v1/explore lists it (only the fields shown here). */
interface Board {
  project: string;
  owner: string | null;
  description: string | null;
  runs: number;
  last_unix: number | null;
  series: { key: string; step: number[]; value: number[] } | null;
}

const PROJECT = /^[A-Za-z0-9_.-]{1,64}$/;
const str = (v: unknown, max: number): string | null => (typeof v === "string" && v.length <= max ? v : null);
const nums = (v: unknown): number[] => (Array.isArray(v) ? v.filter((x): x is number => typeof x === "number" && Number.isFinite(x)).slice(0, 64) : []);

/** Keep what the cards use, of the shape they expect; anything else is dropped. */
function parse(body: unknown): Board[] {
  const list = (body as { projects?: unknown })?.projects;
  if (!Array.isArray(list)) return [];
  const out: Board[] = [];
  for (const x of list.slice(0, track.publicBoards.limit)) {
    const project = str(x?.project, 64);
    if (!project || !PROJECT.test(project)) continue;
    const s = x?.series;
    const step = nums(s?.step), value = nums(s?.value);
    out.push({
      project,
      owner: str(x?.owner, 32),
      description: str(x?.description, 200),
      runs: typeof x?.runs === "number" ? x.runs : 0,
      last_unix: typeof x?.last_unix === "number" ? x.last_unix : null,
      series: step.length >= 2 && step.length === value.length ? { key: str(s?.key, 200) ?? "", step, value } : null,
    });
  }
  return out;
}

const ago = (unix: number | null): string => {
  if (unix == null) return "";
  const s = Math.max(0, Date.now() / 1000 - unix);
  if (s < 3600) return `${Math.max(1, Math.round(s / 60))} min ago`;
  if (s < 86400) return `${Math.round(s / 3600)} h ago`;
  return `${Math.round(s / 86400)} d ago`;
};

/** The polyline of a series in a w x h box. */
function points(xs: number[], ys: number[], w: number, h: number): string {
  const [x0, x1] = [Math.min(...xs), Math.max(...xs)], [y0, y1] = [Math.min(...ys), Math.max(...ys)];
  const sx = x1 > x0 ? (w - 2) / (x1 - x0) : 0, sy = y1 > y0 ? (h - 4) / (y1 - y0) : 0;
  return xs.map((x, i) => `${(1 + (x - x0) * sx).toFixed(1)},${(h - 2 - (y1 > y0 ? (ys[i] - y0) * sy : (h - 4) / 2)).toFixed(1)}`).join(" ");
}

/**
 * "Public boards": fetched in the browser from the app (no cookies sent). The static HTML has
 * none of it; if the fetch fails, times out or lists nothing, the section is never shown.
 */
export default function PublicBoards() {
  const c = track.publicBoards;
  const [boards, setBoards] = createSignal<Board[]>([]);
  onMount(() => {
    const ctl = new AbortController();
    const timer = setTimeout(() => ctl.abort(), 8000);
    fetch(c.api, { credentials: "omit", signal: ctl.signal, referrerPolicy: "no-referrer" })
      .then((r) => (r.ok ? r.json() : null))
      .then((b) => setBoards(parse(b)))
      .catch(() => setBoards([]))
      .finally(() => clearTimeout(timer));
  });
  return (
    <Show when={boards().length}>
      <section class="mt-14" aria-labelledby={c.id}>
        <div class="flex flex-wrap items-baseline justify-between gap-3">
          <h3 id={c.id} class="text-[1.3rem] tracking-[-0.02em]">{c.h3}</h3>
          <a href={c.allHref} rel="external" class="text-accent underline underline-offset-4 text-[.95rem]">{c.all} ↗</a>
        </div>
        <p class="mt-2 text-dim leading-relaxed max-w-[62ch]">{c.sub}</p>
        <ul class="mt-6 grid gap-5 sm:grid-cols-2 lg:grid-cols-3 list-none p-0">
          <For each={boards()}>
            {(b) => (
              <li class="card card-hover flex flex-col gap-2 min-w-0 !p-5">
                <span class="mono text-[.98rem] font-600 truncate">{b.project}</span>
                <Show when={b.description}>
                  <p class="text-dim text-[.92rem] leading-snug [overflow-wrap:anywhere]">{b.description}</p>
                </Show>
                <Show when={b.series}>
                  {(s) => (
                    <figure class="mt-1">
                      <svg viewBox="0 0 240 48" preserveAspectRatio="none" class="w-full h-12 block" role="img" aria-label={`${s().key} over training`}>
                        <polyline points={`1,47 ${points(s().step, s().value, 240, 48)} 239,47`} fill="color-mix(in srgb, var(--accent) 14%, transparent)" stroke="none" />
                        <polyline points={points(s().step, s().value, 240, 48)} fill="none" stroke="var(--accent)" stroke-width="1.7" vector-effect="non-scaling-stroke" stroke-linejoin="round" />
                      </svg>
                      <figcaption class="mono text-[.74rem] text-mute truncate mt-1">{s().key}</figcaption>
                    </figure>
                  )}
                </Show>
                <p class="text-mute text-[.82rem] mt-auto">
                  {b.owner ? `@${b.owner} · ` : ""}{b.runs} {b.runs === 1 ? "run" : "runs"}{b.last_unix ? ` · ${c.updated} ${ago(b.last_unix)}` : ""}
                </p>
                <a href={c.boardHref + encodeURIComponent(b.project)} rel="external" class="text-accent underline underline-offset-4 text-[.92rem] self-start" aria-label={`${c.open}: ${b.project}`}>
                  {c.open} ↗
                </a>
              </li>
            )}
          </For>
        </ul>
      </section>
    </Show>
  );
}
