import { createResource, createSignal, For, Show } from 'solid-js';
import { api, type ExploreCard } from '@/logic/account';
import { hrefFor, setHash } from '@/lib/hash';
import { When } from '@/components/PortalBits';
import Sparkline from '@/components/Sparkline';

const PAGE = 24;
const boardPatch = (project: string) => ({ project, run: null, board: null, view: null, panel: null, user: null, trial: null });
const profilePatch = (user: string) => ({ view: 'profile' as const, user, project: null, run: null, board: null, panel: null, trial: null });
const newBoardPatch = { isNew: true, project: null, run: null, board: null, view: null, panel: null, user: null, trial: null };
const last = (xs: number[]) => xs[xs.length - 1];
const fmt = (v: number) => (Math.abs(v) >= 1e4 || (Math.abs(v) < 1e-3 && v !== 0) ? v.toExponential(2) : +v.toPrecision(4) + '');

/** /explore: boards people made public, newest activity first. A card opens the board. */
export default function ExploreView() {
  const [more, setMore] = createSignal<ExploreCard[]>([]);
  const [next, setNext] = createSignal<number | null>(null);
  const [busy, setBusy] = createSignal(false);
  const [page] = createResource(async () => {
    try { const p = await api.explore(PAGE); setNext(p.next_offset); return p; } catch { return null; }
  });
  const cards = () => [...(page()?.projects ?? []), ...more()];
  const loadMore = async () => {
    const n = next(); if (n == null) return;
    setBusy(true);
    try { const p = await api.explore(PAGE, n); setMore([...more(), ...p.projects]); setNext(p.next_offset); } catch { setNext(null); } finally { setBusy(false); }
  };
  return (
    <section class="portal explore">
      <div class="explore-head">
        <div>
          <h2>Explore</h2>
          <p class="note">Boards people made public, most recently updated first. Open one to see its runs and 3D charts.</p>
        </div>
        <a class="btn btn-primary" href={hrefFor(newBoardPatch)}
          onClick={(e) => { e.preventDefault(); setHash(newBoardPatch, true); }}>+ Start your own board (no signup)</a>
      </div>
      <Show when={!page.loading} fallback={<p class="note">loading…</p>}>
        <Show when={page()} fallback={<p class="note">Could not load the public boards. Reload to try again.</p>}>
          <Show when={cards().length} fallback={<p class="note">No public boards yet. Start one above and share the link.</p>}>
            <ul class="ecards">
              <For each={cards()}>{(c) => (
                <li class="ecard">
                  <a class="ecard-main" href={hrefFor(boardPatch(c.project))}
                    title={'open the board of ' + c.project} aria-label={'open board: ' + c.project}
                    onClick={(e) => { e.preventDefault(); setHash(boardPatch(c.project), true); }}>
                    <span class="ecard-name mono">{c.project}</span>
                    <Show when={c.description}><span class="ecard-desc">{c.description}</span></Show>
                    <Show when={c.series} fallback={<span class="ecard-nospark dim">no series yet</span>}>{(s) => (
                      <span class="ecard-spark">
                        <Sparkline step={s().step} value={s().value} label={`${s().key} over steps in ${c.run}`} />
                        <span class="ecard-key mono dim">{s().key} <b>{fmt(last(s().value))}</b> at step {last(s().step)}</span>
                      </span>
                    )}</Show>
                  </a>
                  <span class="ecard-meta note">
                    <Show when={c.owner} fallback={<span class="dim">no public profile</span>}>{(o) => (
                      <a href={hrefFor(profilePatch(o()))} title={'@' + o() + "'s public projects"}
                        onClick={(e) => { e.preventDefault(); setHash(profilePatch(o()), true); }}>@{o()}</a>
                    )}</Show>
                    {' · '}{c.runs} run{c.runs === 1 ? '' : 's'}{' · '}updated <When unix={c.last_unix} never="-" />
                  </span>
                  <Show when={c.metrics.length > 1}><span class="ecard-metrics mono dim" title="metrics of the newest run">{c.metrics.join(' · ')}</span></Show>
                </li>
              )}</For>
            </ul>
            <Show when={next() != null}>
              <button type="button" disabled={busy()} aria-label="show more public boards" onClick={() => void loadMore()}>{busy() ? 'loading…' : 'more'}</button>
            </Show>
          </Show>
        </Show>
      </Show>
    </section>
  );
}
