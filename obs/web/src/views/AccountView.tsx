import { createMemo, createSignal, For, Show } from 'solid-js';
import { api, ApiError, claimTokenIn, DESCRIPTION_MAX, projectNameProblem, type Cred, type MintedToken } from '@/logic/account';
import { webauthn } from '@/logic/account';
import { me, meError, refreshMe, signOut, goLogin, heldAnonTokens, claimProject, extPending, extLink, extCancel, extError, dismissExtError, confirmNeeded } from '@/stores/account';
import { showToast } from '@/stores/ui';
import { EmailMethod, ExternalButton, externalMethod, externalMethods, PasskeyMethod, SshMethod, ZafuMethod } from '@/components/SignInMethods';
import { ConfirmButton, CopyLine, ExtUsed, Msg, When, useAction } from '@/components/PortalBits';

const KIND: Record<string, string> = { ssh: 'SSH key', email: 'email', zafu: 'zafu', passkey: 'passkey', huggingface: 'Hugging Face', github: 'GitHub' };
// a credential's kind -> the provider id of its sign-in route (/auth/ext/<id>/start)
const EXT_ID: Record<string, string> = { huggingface: 'hf', github: 'github' };
const boardHref = (project: string) => location.pathname + location.search + '#project=' + encodeURIComponent(project);

/** #view=account: credentials, projects, API tokens, sessions, account deletion */
export default function AccountView() {
  return (
    <section class="portal">
      <Show when={me()} fallback={
        <>
          <h2>Account</h2>
          <Show when={meError()} fallback={<p class="note">loading…</p>}>
            <div class="err" role="alert">{meError()}</div>
            <div class="prow"><button type="button" title="load the account again" aria-label="retry loading the account" onClick={() => void refreshMe()}>retry</button>
              <button type="button" title="go to the sign-in page" aria-label="go to sign in" onClick={goLogin}>sign in</button></div>
          </Show>
        </>
      }>{(m) => (
        <>
          <h2>Account</h2>
          <p class="note"><span class="mono acct">{m().account.id}</span> created <When unix={m().account.created} /></p>
          <AddLogin />
          <SecondWayNudge />
          <Credentials />
          <Notices />
          <PublicProfile />
          <Projects />
          <Tokens />
          <Sessions />
          <DeleteAccount />
        </>
      )}</Show>
    </section>
  );
}

/** a Hugging Face / GitHub login the provider vouched for, waiting to be added to this account (explicit confirm, fresh session) */
function AddLogin() {
  const a = useAction();
  return (
    <>
    {/* a provider's answer that did not work, or a waiting login this tab lost (reloaded, restored: review r24, R24-01) */}
    <Show when={extError()}><div class="err" role="alert">{extError()} <button type="button" title="hide this message" aria-label="dismiss" onClick={dismissExtError}>ok</button></div></Show>
    <Show when={extPending()}>{(p) => (
      <div class="pbox createlink" role="group" aria-label={`Add the ${p().title} login to this account`}>
        <p><b>Add the {p().title} login <bdi class="extname">{p().display}</bdi> to this account?</b></p>
        <ExtUsed p={p()} />
        <p class="note">After this, signing in with {p().title} opens this account. It needs a sign-in from the last 10 minutes; if you are asked to confirm, use a method under "Confirm it's you" below (this login keeps waiting), then press Add again.</p>
        <div class="prow">
          <button type="button" class="pri" disabled={a.busy()} title={`add the ${p().title} login to this account`} aria-label={`add the ${p().title} login`} onClick={() => a.run(() => extLink(p().title + ' login'))}>{a.busy() ? 'adding…' : 'Add it'}</button>
          <button type="button" disabled={a.busy()} title="do not add it" aria-label="cancel" onClick={() => void extCancel()}>Cancel</button>
        </div>
        <Msg err={a.err()} />
      </div>
    )}</Show>
    </>
  );
}

// "Add a second way to sign in", once per account in this browser (design section 1.6)
const NUDGE = 'obs-second-way:';
const [nudgeFor, setNudgeFor] = createSignal('');
function SecondWayNudge() {
  const id = () => me()!.account.id;
  const only = () => me()!.creds.filter((c) => !(c.kind === 'ssh' && (c as { verified?: boolean }).verified === false)).length === 1;
  const seen = () => { try { return localStorage.getItem(NUDGE + id()) === '1'; } catch { return true; } };
  // first time this browser sees the account with a single way in: show it, remember that it was shown
  if (only() && !seen() && !nudgeFor()) { setNudgeFor(id()); try { localStorage.setItem(NUDGE + id(), '1'); } catch { /* page-only */ } }
  return (
    <Show when={nudgeFor() === id() && only()}>
      <div class="pbox nudge" role="note" aria-label="add a second way to sign in">
        <p><b>Add a second way to sign in</b></p>
        <p class="note">This account has one way in. If you lose it you lose the account, and your projects with it. Add a passkey, an email address or another login under "Add another" below.</p>
        <div class="prow"><button type="button" title="hide this reminder" aria-label="got it" onClick={() => setNudgeFor('')}>Got it</button></div>
      </div>
    </Show>
  );
}

/** the last changes to the account's sign-in methods (kept for accounts without an email address) */
function Notices() {
  return (
    <Show when={me()!.notices?.length}>
      <h3 class="psub">Recent changes to your sign-in methods</h3>
      <ul class="notices"><For each={me()!.notices}>{(n) => <li><When unix={n.at} /> {n.text}</li>}</For></ul>
    </Show>
  );
}

/** the account's public handle: a profile page listing its public projects */
function PublicProfile() {
  const [val, setVal] = createSignal('');
  const [msg, setMsg] = createSignal('');
  const cur = () => me()!.account.handle || null;
  const save = async (h: string | null) => {
    setMsg('');
    try {
      await api.setHandle(h);
      await refreshMe();
      showToast(h ? `your profile is @${h.toLowerCase()}` : 'public profile removed');
    } catch (e) {
      const code = e instanceof ApiError ? e.code : '';
      setMsg(code === 'name_taken' ? 'That handle is taken.' : code === 'bad_name' ? 'A handle is 3 to 32 lowercase letters, digits and single hyphens (some names are reserved).' : String((e as Error).message || e));
    }
  };
  return (
    <>
      <h3>Public profile</h3>
      <p class="note">A handle gives this account a public page listing its <b>public</b> projects; private projects never appear there.</p>
      <Show when={cur()} fallback={
        <div class="prow">
          <label>handle <input value={val()} placeholder="your-handle" aria-label="public handle" onInput={(e) => setVal(e.currentTarget.value)} onKeyDown={(e) => { if (e.key === 'Enter' && val().trim()) void save(val().trim()); }} /></label>
          <button type="button" disabled={!val().trim()} title="claim this handle for a public profile" aria-label="set the public handle" onClick={() => void save(val().trim())}>set</button>
        </div>
      }>{(h) => (
        <div class="prow">
          <a href={location.pathname + location.search + '#view=profile&u=' + h()} title="open your public profile">@{h()}</a>
          <button type="button" title="remove the handle (the profile page goes away; projects are unchanged)" aria-label="remove the public handle" onClick={() => void save(null)}>remove</button>
        </div>
      )}</Show>
      <Show when={msg()}><div class="err" role="alert">{msg()}</div></Show>
    </>
  );
}

function Credentials() {
  const a = useAction();
  // the account's own Hugging Face / GitHub logins, offered by this server: each confirms it's you
  const ownExternal = () => [...new Set(me()!.creds.map((c) => EXT_ID[c.kind]).filter((id): id is string => !!id && !!externalMethod(id)))];
  const remove = (c: Cred) => a.run(async () => { await api.removeCred(c.id); await refreshMe(); showToast(`removed ${KIND[c.kind] || c.kind}`); });
  return (
    <>
      <h2>Credentials</h2>
      <p class="note">Any of these signs in to this account. Keep at least two, so losing one is not losing the account.</p>
      <div class="ptwrap"><table class="ptable">
        <thead><tr><th>kind</th><th>label</th><th>added</th><th>last used</th><th /></tr></thead>
        <tbody><For each={me()!.creds}>{(c) => (
          <tr>
            <td>{KIND[c.kind] || c.kind}</td>
            <td class="lab mono" title={c.label}>{c.label || '-'}</td>
            <td data-h="added"><When unix={c.added} /></td>
            <td data-h="last used"><When unix={c.last_used} /></td>
            <td class="act"><ConfirmButton label="remove" confirm="remove it" what={`${KIND[c.kind] || c.kind} ${c.label}`} run={() => remove(c)} /></td>
          </tr>
        )}</For></tbody>
      </table></div>
      <Msg err={a.err()} />
      {/* only when needed: the session is stale, or an action asked for it */}
      <Show when={confirmNeeded()}>
        <h3 class="psub">Confirm it's you</h3>
        <p class="note">Adding or removing a sign-in method, creating a token that may spend credits and deleting the account need a sign-in from the last 10 minutes. Sign in again here with a method this account already has (an email link to one of its addresses works too).</p>
        <div class="pgrid">
          <For each={ownExternal()}>{(id) => <div class="pbox"><h3>{externalMethod(id)!.title}</h3><ExternalButton id={id} next="account" verb="Confirm" /><p class="note">Signs in again with this account's {externalMethod(id)!.title} login. A login waiting to be added stays.</p></div>}</For>
          <Show when={webauthn().available()}><div class="pbox"><h3>Passkey</h3><PasskeyMethod mode="login" /></div></Show>
          <div class="pbox"><h3>zafu wallet</h3><ZafuMethod mode="login" /></div>
        </div>
      </Show>
      <h3 class="psub">Add another</h3>
      <div class="pgrid">
        <For each={externalMethods()}>{(m) => <div class="pbox"><h3>{m.title}</h3><ExternalButton id={m.id} next="account" verb="Add" /><p class="note">You confirm it here before it is added.</p></div>}</For>
        <div class="pbox"><h3>Email</h3><EmailMethod /></div>
        <Show when={webauthn().available()}><div class="pbox"><h3>Passkey</h3><PasskeyMethod mode="add" /></div></Show>
        <div class="pbox"><h3>zafu wallet</h3><ZafuMethod mode="add" /></div>
        <div class="pbox"><h3>SSH key</h3><SshAdd /><SshMethod /></div>
      </div>
    </>
  );
}

function SshAdd() {
  const [key, setKey] = createSignal('');
  const a = useAction();
  const add = (e: Event) => {
    e.preventDefault();
    const k = key().trim();
    if (!/^(ssh-(ed25519|rsa|dss)|ecdsa-sha2-nistp\d+|sk-(ssh-ed25519|ecdsa-sha2-nistp256)@openssh\.com) [A-Za-z0-9+/=]+/.test(k)) { a.setErr('Paste one public key line, e.g. the contents of ~/.ssh/id_ed25519.pub.'); return; }
    void a.run(async () => { await api.addSshKey(k); setKey(''); await refreshMe(); showToast('SSH key added'); });
  };
  return (
    <form onSubmit={add}>
      <textarea rows={3} placeholder="ssh-ed25519 AAAA… you@host" name="ssh-key" aria-label="SSH public key" spellcheck={false} value={key()} onInput={(e) => setKey(e.currentTarget.value)} />
      <div class="prow"><button type="submit" class="pri" disabled={a.busy() || !key().trim()} title="add this public key to the account" aria-label="add SSH key">{a.busy() ? 'adding…' : 'Add key'}</button>
        <span class="note">or run, with that key loaded:</span></div>
      <Msg err={a.err()} />
    </form>
  );
}

/** a project's one-line description (plain text, shown on the public profile and in Explore) */
function Description(props: { project: string; value: string }) {
  const [text, setText] = createSignal(props.value);
  const a = useAction();
  const changed = () => text().trim() !== props.value;
  const save = (e: Event) => {
    e.preventDefault();
    void a.run(async () => { await api.setDescription(props.project, text().trim() || null); await refreshMe(); showToast(`description of ${props.project} saved`); });
  };
  return (
    <form class="pdesc" onSubmit={save}>
      <input type="text" name="project-description" placeholder="Description (optional, one line)" maxLength={DESCRIPTION_MAX} spellcheck={true} autocomplete="off"
        aria-label={'description of ' + props.project} value={text()} onInput={(e) => { setText(e.currentTarget.value); a.setErr(''); }} />
      <Show when={changed()}><button type="submit" disabled={a.busy()} aria-label={'save the description of ' + props.project}>{a.busy() ? 'saving…' : 'save'}</button></Show>
      <Msg err={a.err()} />
    </form>
  );
}

function Projects() {
  const [name, setName] = createSignal('');
  const [vis, setVis] = createSignal<'private' | 'public'>('private');
  const create = useAction(), row = useAction(), claim = useAction();
  const problem = () => (name() ? projectNameProblem(name()) : null);
  const owned = createMemo(() => new Set(me()!.projects.filter((p) => !p.anon).map((p) => p.name)));
  const claimable = createMemo(() => (me(), heldAnonTokens().filter((t) => t.project.startsWith('anon-') && !owned().has(t.project))));
  const submit = (e: Event) => {
    e.preventDefault();
    const n = name().trim(), p = projectNameProblem(n);
    if (p) { create.setErr(p); return; }
    void create.run(async () => { await api.createProject(n, vis()); setName(''); await refreshMe(); showToast(`project ${n} created`); });
  };
  return (
    <>
      <h2>Projects</h2>
      <Show when={me()!.projects.length} fallback={<p class="note">No projects yet.</p>}>
        <div class="ptwrap"><table class="ptable">
          <thead><tr><th>name</th><th>visibility</th><th>runs</th><th>last run</th><th /></tr></thead>
          <tbody><For each={me()!.projects}>{(p) => (
            <tr>
              <td class="mono"><a href={boardHref(p.name)} title={'open the board of ' + p.name}>{p.name}</a>
                <Show when={p.anon}> <span class="tag" title="anonymous project: claim it below to keep it">anon{p.expires ? ', expires ' : ''}<Show when={p.expires}><When unix={p.expires} /></Show></span></Show>
                <Description project={p.name} value={p.description ?? ''} /></td>
              <td data-h="visibility">{p.visibility}</td>
              <td class="num" data-h="runs">{p.runs}</td>
              <td data-h="last run"><When unix={p.last_unix} never="-" /></td>
              <td class="act">
                <button type="button" disabled={row.busy()} title={p.visibility === 'private' ? 'anyone with the URL can read it, and it appears in Explore' : 'only you and project tokens can read it'}
                  aria-label={(p.visibility === 'private' ? 'make public: ' : 'make private: ') + p.name}
                  onClick={() => row.run(async () => { await api.setVisibility(p.name, p.visibility === 'private' ? 'public' : 'private'); await refreshMe(); })}>
                  {p.visibility === 'private' ? 'make public' : 'make private'}</button>
                <a class="btnlink" href={boardHref(p.name)} title={'open the board of ' + p.name} aria-label={'open board: ' + p.name}>open board</a>
              </td>
            </tr>
          )}</For></tbody>
        </table></div>
      </Show>
      <Msg err={row.err()} />
      <form class="prow" onSubmit={submit}>
        <input type="text" class="mono" placeholder="new-project-name" name="project-name" aria-label="new project name" spellcheck={false} autocomplete="off" maxLength={40} value={name()} onInput={(e) => { setName(e.currentTarget.value.toLowerCase()); create.setErr(''); }} />
        <label>visibility <select name="project-visibility" aria-label="new project visibility" value={vis()} onChange={(e) => setVis(e.currentTarget.value as 'private' | 'public')}>
          <option value="private">private</option><option value="public">public</option></select></label>
        <button type="submit" class="pri" disabled={create.busy() || !name() || !!problem()} title="create the project" aria-label="create project">{create.busy() ? 'creating…' : 'Create project'}</button>
      </form>
      <Msg err={create.err() || problem() || ''} />
      <p class="note">Private: readable with your session or a project token. Public: anyone with the URL. Public boards appear in <a href="#view=explore">Explore</a>, with their description.</p>
      <Show when={claimable().length}>
        <h3 class="psub">Anonymous boards in this browser</h3>
        <p class="note">This tab holds the write token of these anonymous projects. Claiming one makes it yours: it keeps its name and stops expiring.</p>
        <For each={claimable()}>{(t) => (
          <div class="prow">
            <a class="mono" href={boardHref(t.project)} title={'open the board of ' + t.project}>{t.project}</a>
            <button type="button" class="pri" disabled={claim.busy()} title={'make ' + t.project + ' a project of this account'} aria-label={'claim ' + t.project}
              onClick={() => claim.run(async () => { await api.claim(t.project, t.token); await refreshMe(); showToast(`${t.project} is now yours`); })}>claim</button>
          </div>
        )}</For>
        <Msg err={claim.err()} />
      </Show>
      <ClaimByToken />
    </>
  );
}

/** "Claim a project": paste the claim link a command printed (POST /api/v1/projects: curl, wandb, `ssh … token`)
 *  or the project's token. The server names the project (POST /api/v1/claim/peek), then it is claimed. The
 *  token stays in the page: the form is never submitted as a URL, and the field is cleared once used. */
function ClaimByToken() {
  const [text, setText] = createSignal('');
  const a = useAction();
  const submit = (e: Event) => {
    e.preventDefault();
    const token = claimTokenIn(text());
    if (!token) { a.setErr('Paste the claim link (…/api/v1/claim/obsc_…) or the project token (obsp_…) the command printed.'); return; }
    void a.run(async () => {
      let project: string, claimed: boolean;
      try { ({ project, claimed } = await api.claimPeek(token)); }
      catch (err) {
        if (err instanceof ApiError && err.status === 404) throw new Error('That is not a live claim link or token of an anonymous project: it was already claimed with it, or it expired, was revoked or deleted.');
        throw err;
      }
      if (claimed && me()?.projects.some((x) => x.name === project)) { setText(''); showToast(`${project} is already yours`); return; }
      await claimProject(project, token);
      setText('');
      showToast(`${project} is now yours and no longer expires`);
    });
  };
  return (
    <>
      <h3 class="psub">Claim a project</h3>
      <p class="note">Started a project from the command line (curl, wandb or <span class="mono">ssh … token</span>)? Paste the claim link it printed, or its token, to make it yours: it stops expiring and becomes private.</p>
      <form class="prow" onSubmit={submit} autocomplete="off">
        <input type="password" class="mono" placeholder="claim link or token" name="claim-token" aria-label="claim link or project token" spellcheck={false} autocomplete="off" value={text()} onInput={(e) => { setText(e.currentTarget.value); a.setErr(''); }} />
        <button type="submit" class="pri" disabled={a.busy() || !text().trim()} title="make that project one of this account's" aria-label="claim the project">{a.busy() ? 'claiming…' : 'Claim'}</button>
      </form>
      <Msg err={a.err()} />
    </>
  );
}

function Tokens() {
  const projects = () => me()!.projects.map((p) => p.name);
  const [project, setProject] = createSignal('');
  const [label, setLabel] = createSignal('');
  const [days, setDays] = createSignal('90');
  const [spend, setSpend] = createSignal(false);
  const [minted, setMinted] = createSignal<(MintedToken & { project: string }) | null>(null);
  const mint = useAction(), revoke = useAction();
  const target = () => project() || projects()[0] || '';
  const submit = (e: Event) => {
    e.preventDefault();
    const p = target();
    if (!p) { mint.setErr('Create a project first.'); return; }
    void mint.run(async () => {
      const r = await api.mintToken(p, label().trim(), days() ? +days() : undefined, spend());
      setMinted({ ...r, project: p }); setLabel(''); setSpend(false); await refreshMe();
    });
  };
  return (
    <>
      <h2>API tokens</h2>
      <p class="note">A project token writes runs to one project and reads it when it is private. Use it from training machines and CI.</p>
      <Show when={minted()}>{(t) => (
        <div class="psecret" role="status">
          <b>New token for {t().project}.</b> It is shown once; copy it now.
          <CopyLine text={t().token} what="the token" />
          <div class="note">run with it:</div>
          <CopyLine text={`MODGRAD_TOKEN=${t().token} MODGRAD_PROJECT=${t().project} modgrad run -- python train.py`} what="the run command" />
          <div class="prow"><button type="button" title="hide the token; it cannot be shown again" aria-label="done, hide the token" onClick={() => setMinted(null)}>done, hide it</button></div>
        </div>
      )}</Show>
      <Show when={me()!.tokens.length} fallback={<p class="note">No tokens.</p>}>
        <div class="ptwrap"><table class="ptable">
          <thead><tr><th>project</th><th>label</th><th>created</th><th>expires</th><th>last used</th><th /></tr></thead>
          <tbody><For each={me()!.tokens}>{(t) => (
            <tr>
              <td class="mono">{t.project}</td><td class="lab">{t.label || '-'}<Show when={t.spend}> <span class="tag" title="this token may spend the account's credits">spends</span></Show></td>
              <td data-h="created"><When unix={t.created} /></td><td data-h="expires"><When unix={t.expires} never="no expiry" /></td><td data-h="last used"><When unix={t.last_used} /></td>
              <td class="act"><ConfirmButton label="revoke" confirm="revoke it" what={`token ${t.label || t.id} (${t.project})`}
                run={() => revoke.run(async () => { await api.revokeToken(t.id); await refreshMe(); showToast('token revoked'); })} /></td>
            </tr>
          )}</For></tbody>
        </table></div>
      </Show>
      <Msg err={revoke.err()} />
      <form class="prow" onSubmit={submit}>
        <label>project <select name="token-project" aria-label="token project" value={target()} onChange={(e) => setProject(e.currentTarget.value)}>
          <For each={projects()}>{(p) => <option value={p}>{p}</option>}</For></select></label>
        <input type="text" placeholder="label, e.g. cluster job" name="token-label" aria-label="token label" maxLength={60} value={label()} onInput={(e) => setLabel(e.currentTarget.value)} />
        <label>expires <select name="token-expiry" aria-label="token expiry" value={days()} onChange={(e) => setDays(e.currentTarget.value)}>
          <option value="30">in 30 days</option><option value="90">in 90 days</option><option value="365">in a year</option><option value="">never</option></select></label>
        <label title="let this token use the account's credits (hosted models); leave off for training machines and CI"><input type="checkbox" name="token-spend" aria-label="token may spend credits" checked={spend()} onChange={(e) => setSpend(e.currentTarget.checked)} /> may spend credits</label>
        <button type="submit" class="pri" disabled={mint.busy() || !projects().length} title="create a token for this project" aria-label="create token">{mint.busy() ? 'creating…' : 'Create token'}</button>
      </form>
      <Msg err={mint.err()} />
    </>
  );
}

function Sessions() {
  const a = useAction();
  return (
    <>
      <h2>Sessions</h2>
      <div class="ptwrap"><table class="ptable">
        <thead><tr><th>browser</th><th>signed in</th><th>last seen</th><th /></tr></thead>
        <tbody><For each={me()!.sessions}>{(s) => (
          <tr>
            <td class="lab" title={s.ua}><Show when={s.current}><span class="tag cur">this device</span> </Show>{uaShort(s.ua)}</td>
            <td data-h="signed in"><When unix={s.created} /></td><td data-h="last seen"><When unix={s.last_seen} /></td>
            <td class="act"><ConfirmButton label={s.current ? 'sign out' : 'revoke'} confirm={s.current ? 'sign out here' : 'revoke it'} what={s.current ? 'this session' : 'session ' + uaShort(s.ua)}
              run={() => a.run(async () => { if (s.current) { await signOut(); return; } await api.revokeSession(s.id); await refreshMe(); showToast('session revoked'); })} /></td>
          </tr>
        )}</For></tbody>
      </table></div>
      <Msg err={a.err()} />
    </>
  );
}

function DeleteAccount() {
  const [typed, setTyped] = createSignal('');
  const a = useAction();
  const id = () => me()!.account.id;
  const del = () => a.run(async () => { await api.deleteAccount(id()); await signOut(); showToast('account deleted'); });
  return (
    <>
      <h2>Delete account</h2>
      <div class="pdanger">
        <p class="note">Deletes the account, its sessions and tokens, and the data of every project it owns. This cannot be undone. Type the account id to confirm.</p>
        <div class="prow">
          <input type="text" class="mono" placeholder="acct_…" name="confirm-account-id" aria-label="type the account id to confirm" spellcheck={false} autocomplete="off" value={typed()} onInput={(e) => setTyped(e.currentTarget.value.trim())} />
          <button type="button" class="danger" disabled={typed() !== id() || a.busy()} title="delete the account and its projects' data" aria-label="delete this account" onClick={del}>{a.busy() ? 'deleting…' : 'Delete account'}</button>
        </div>
        <Msg err={a.err()} />
      </div>
    </>
  );
}

/** "Firefox 140 on Linux" from a User-Agent; the full string stays in the cell's title */
export function uaShort(ua: string): string {
  if (!ua) return 'unknown';
  const os = /Android/.test(ua) ? 'Android' : /iPhone|iPad/.test(ua) ? 'iOS' : /Mac OS X/.test(ua) ? 'macOS' : /Windows/.test(ua) ? 'Windows' : /CrOS/.test(ua) ? 'ChromeOS' : /Linux/.test(ua) ? 'Linux' : '';
  const m = /(Edg|OPR|Firefox|Chrome|Version)\/(\d+)/.exec(ua.replace(/Chrome\/\d+[^ ]* (?=.*(Edg|OPR)\/)/, ''));
  const names: Record<string, string> = { Edg: 'Edge', OPR: 'Opera', Version: 'Safari' };
  const b = m ? (names[m[1]] ?? m[1]) + ' ' + m[2] : /^curl|python|Go-http|modgrad/i.test(ua) ? ua.split(/[ /]/)[0] : '';
  return [b, os && 'on ' + os].filter(Boolean).join(' ') || ua.slice(0, 40);
}
