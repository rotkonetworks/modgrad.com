import { createResource, For, Show } from 'solid-js';
import { api, type Profile } from '@/logic/account';
import { hash } from '@/lib/hash';
import { When } from '@/components/PortalBits';

const boardHref = (project: string) => location.pathname + location.search + '#project=' + encodeURIComponent(project);

/** #view=profile&u=<handle>: an account's public face: its public projects, nothing else */
export default function ProfileView() {
  const [p] = createResource(() => hash().user, async (h): Promise<Profile | null> => {
    try { return await api.profile(h); } catch { return null; }
  });
  return (
    <section class="portal profile">
      <Show when={!p.loading} fallback={<p class="note">loading…</p>}>
        <Show when={p()} fallback={<><h2>@{hash().user}</h2><p class="note">No public profile with that handle.</p></>}>{(x) => (
          <>
            <h2>@{x().handle}</h2>
            <p class="note">on modgrad since <When unix={x().since} /> · {x().projects.length} public project{x().projects.length === 1 ? '' : 's'}</p>
            <Show when={x().projects.length} fallback={<p class="note">No public projects yet.</p>}>
              <table class="ptable">
                <thead><tr><th>project</th><th>runs</th><th>last write</th></tr></thead>
                <tbody><For each={x().projects}>{(pr) => (
                  <tr>
                    <td><a href={boardHref(pr.name)} title={`open the board of ${pr.name}`}>{pr.name}</a><Show when={pr.description}> <span class="dim">{pr.description}</span></Show></td>
                    <td class="num">{pr.runs}</td>
                    <td><Show when={pr.last_unix} fallback={<span class="note">-</span>}>{(t) => <When unix={t()} />}</Show></td>
                  </tr>
                )}</For></tbody>
              </table>
            </Show>
          </>
        )}</Show>
      </Show>
    </section>
  );
}
