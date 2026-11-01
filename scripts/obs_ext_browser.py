#!/usr/bin/env python3
"""Sign in with Hugging Face / GitHub in a real browser: the shared-browser cases of reviews r22 to r26
(docs/design/review-r22.md R22-01/02, review-r23.md R23-01/04 and the account page's "Confirm
it's you", review-r24.md R24-01/05/06, review-r25.md R25-01/04, review-r26.md R26-01, review-r27.md R27-01), driven over the Chrome DevTools Protocol against the real
server, the real web app and a fake provider. Exits non-zero if any check fails.

Run (ports 19310-19313; everything stays on this machine):

    cargo build -p modgrad-obs-server --bin modgrad-server --example fake_idp
    (cd obs/web && npm run build)
    D=$(mktemp -d)
    target/debug/examples/fake_idp 19312 $D/broker.sock &
    target/debug/modgrad-server --root $D/root --listen 127.0.0.1:19311 \\
        --public-url http://localhost:19311 --static obs/web/dist --idp-broker-socket $D/broker.sock &
    chromium --headless=new --disable-extensions --remote-debugging-port=19310 --user-data-dir=$D/profile about:blank &
    python3 scripts/obs_ext_browser.py all
    # or one scenario: legit, shared, planted, history, planted_own, reload, methods_down, restore,
    # bfcache, denied, leave, othertab, claim

Then stop the three processes (by their PIDs) and remove $D. Each run needs a fresh server root
and browser profile: the fake provider has one Hugging Face identity ("alice", subject "hf-sub-1")
and one GitHub identity ("alice-gh", id 4242), and `legit` makes an account with them. `localhost`
is a secure context, so the `__Host-` cookies work over http here. `--disable-extensions`: some
machines' Chromium loads policy-installed extensions even into a fresh profile. Needs
`pip install websockets`.

`restore` starts and stops a Chromium of its own (OBS_CHROMIUM, its own profile, CDP port
OBS_RESTORE_CDP_PORT), by its PID: a browser restart with "continue where you left off" brings the
tab back with its sessionStorage and the persistent pending cookie (review r24, R24-01).

`bfcache` leaves the create-or-link page in the same tab (to the provider from "sign in another way", or
to another site) and comes Back. It runs twice: as served (the shell's `Cache-Control: no-store` may keep
the page out of the back/forward cache, and Back loads it afresh), and with that header removed from the
app's documents by the DevTools protocol, so that Back is a back/forward cache restore and the page's
`pageshow` handler is what ends the login (review r25, R25-01). The fake provider's origin is
OBS_IDP (http://127.0.0.1:19312).

`leave` leaves the create-or-link screen for another view of the app in the same document (a header
tab, then "sign in"; a pushed hash, then Back) and checks that the login ended; and that a provider
continuation landing on the board it keeps (`next=board:anon-…`) keeps it (review r26, R26-01). And (r27)
that a move to another view while the page's claim is still on its way ends the login when the claim lands.

`othertab` is the r27 chain (R27-01): the victim's first-time GitHub login waits and the victim closes the
tab; another tab of the same browser (no nonce) navigates to `start?next=account&pending=1`, and to the same
with a made-up token, and signs in with the account's own Hugging Face. It must land with no prompt and no
nonce, the waiting login must have ended, and nothing must be added. `legit` checks that the real
continuation starts with a one-use token (`pending=<43 chars>`).

`claim` claims a project made from the command line (POST /api/v1/projects from this script, as curl,
wandb or `ssh … token` make them; the browser holds none of its tokens): the printed claim link opened in
the browser lands on the app's claim page with the token out of the URL; the board says "Unclaimed";
"Continue with Hugging Face" there signs in and the project is claimed; the board no longer says
"Unclaimed". Then a signed-in board header's "Claim it" (the tab holds the token) and the account page's
"Claim a project" field. Screenshots go to OBS_SHOTS (default tmp/ at the repo root) as claim-*.png.

The tab nonce lives in the page's memory only (r24); the checks read it off the `X-Mg-Ext-Nonce`
header of the app's own `/api/v1/auth/methods` call, which every page load makes.

Env: OBS_CDP_PORT (19310), OBS_APP (http://localhost:19311), OBS_IDP (http://127.0.0.1:19312),
OBS_CHROMIUM (chromium), OBS_RESTORE_CDP_PORT (19313), OBS_SHOTS (tmp/ at the repo root).
"""
import asyncio
import base64
import itertools
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import urllib.parse
import urllib.request

import websockets

PORT = int(os.environ.get("OBS_CDP_PORT", "19310"))
APP = os.environ.get("OBS_APP", "http://localhost:19311")
IDP = os.environ.get("OBS_IDP", "http://127.0.0.1:19312")
CHROMIUM = os.environ.get("OBS_CHROMIUM", "chromium")
RESTORE_PORT = int(os.environ.get("OBS_RESTORE_CDP_PORT", "19313"))
SHOTS = os.environ.get("OBS_SHOTS", os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "tmp"))
MARKER = "obs-ext-pending"  # sessionStorage: "a login waited in this tab" (no secret), obs/web/src/stores/account.ts
NONCE_HEADER = "x-mg-ext-nonce"
INTERRUPTED = "This sign-in was interrupted"
USED = "in this browser. If that was not you"  # the age line on every create or add screen (review r26)
_ids = itertools.count(1)
failures = []
# the client address new tabs claim (X-Real-IP, believed from loopback), if set: the server allows 30
# sign-in starts per address per 10 minutes, and `all` makes more than that; the limit is not what a
# scenario run under it tests
as_address = None


def check(ok, what):
    print(("ok   " if ok else "FAIL ") + what)
    if not ok:
        failures.append(what)


class Tab:
    @classmethod
    async def new(cls, url="about:blank", port=None):
        port = port or PORT
        req = urllib.request.Request(f"http://127.0.0.1:{port}/json/new?{url}", method="PUT")
        return await cls.attach(json.load(urllib.request.urlopen(req)), port)

    @classmethod
    async def attach(cls, t, port=None):
        """Drive an existing target (a /json/list or /json/new entry)."""
        tab = cls()
        tab.port = port or PORT
        tab.ws = await websockets.connect(t["webSocketDebuggerUrl"], max_size=1 << 24)
        tab.id = t["id"]
        tab.events = []
        tab.strip_cache = False
        await tab.cmd("Page.enable")
        await tab.cmd("Runtime.enable")
        await tab.cmd("Network.enable")
        if as_address:
            await tab.cmd("Network.setExtraHTTPHeaders", headers={"X-Real-IP": as_address})
        return tab

    async def cmd(self, method, **params):
        i = next(_ids)
        await self.ws.send(json.dumps({"id": i, "method": method, "params": params}))
        while True:
            m = json.loads(await self.ws.recv())
            if m.get("id") == i:
                if "error" in m:
                    raise RuntimeError(m["error"])
                return m.get("result", {})
            if "method" in m:
                await self.event(m)

    async def drain(self, wait=0.3):
        """Collect the events that arrived while nothing was asked."""
        try:
            while True:
                m = json.loads(await asyncio.wait_for(self.ws.recv(), wait))
                if "method" in m:
                    await self.event(m)
        except asyncio.TimeoutError:
            pass

    async def event(self, m):
        """Keep an event. With `strip_cache` (see `strip_document_cache`), an app document paused at its
        response goes on at once without its Cache-Control header (a navigation waits for it, so it
        cannot wait for the next command)."""
        if self.strip_cache and m["method"] == "Fetch.requestPaused" and m["params"]["request"]["url"].startswith(APP):
            p = m["params"]
            hs = [h for h in p.get("responseHeaders", []) if h["name"].lower() != "cache-control"]
            await self.ws.send(json.dumps({"id": next(_ids), "method": "Fetch.continueResponse", "params": {"requestId": p["requestId"], "responseCode": p["responseStatusCode"], "responseHeaders": hs}}))
            return
        self.events.append(m)

    async def pause(self, secs):
        """Wait `secs`, taking in the events meanwhile (so that paused app documents go on)."""
        end = time.monotonic() + secs
        while time.monotonic() < end:
            await self.drain(min(0.1, max(0.01, end - time.monotonic())))

    async def strip_document_cache(self):
        """Serve the app's documents to this tab without `Cache-Control` (no `no-store`): a browser that
        puts no-store pages in the back/forward cache, or a proxy that drops the header."""
        self.strip_cache = True
        await self.cmd("Fetch.enable", patterns=[{"urlPattern": APP + "/*", "resourceType": "Document", "requestStage": "Response"}])

    async def callback_location(self):
        """The Location the provider callback's 303 sent this tab to: the URL the browser's history
        keeps, fragment (and claim ticket) included, before the page rewrites it (review r23)."""
        await self.drain()
        for m in reversed(self.events):
            if m["method"] == "Network.requestWillBeSent":
                rr = m["params"].get("redirectResponse")
                if rr and "/callback" in rr.get("url", ""):
                    h = {k.lower(): v for k, v in rr.get("headers", {}).items()}
                    return h.get("location")
        return None

    async def nav(self, url, wait=2.5):
        await self.cmd("Page.navigate", url=url)
        await self.pause(wait)

    async def js(self, expr):
        r = await self.cmd("Runtime.evaluate", expression=expr, awaitPromise=True, returnByValue=True)
        return r.get("result", {}).get("value")

    async def text(self):
        return (await self.js("document.body.innerText")) or ""

    async def click(self, label, wait=2.5):
        """Click the first button or link whose text starts with `label`."""
        r = await self.js(
            "(()=>{const b=[...document.querySelectorAll('button,a')].find(b=>b.textContent.trim().startsWith(%s));"
            "if(!b)return false;b.click();return true})()" % json.dumps(label)
        )
        await self.pause(wait)
        return r

    async def marker(self):
        """The tab nonce the page holds: the X-Mg-Ext-Nonce of its last /api/v1/auth/methods call (each
        page load makes one, after claiming its ticket); None if it sent none. The script's own fetches
        never go to that route, so they do not count."""
        await self.drain()
        for m in reversed(self.events):
            if m["method"] == "Network.requestWillBeSent" and "/api/v1/auth/methods" in m["params"]["request"]["url"]:
                h = {k.lower(): v for k, v in m["params"]["request"].get("headers", {}).items()}
                return h.get(NONCE_HEADER)
        return None

    async def shot(self, name):
        """A PNG of the page to SHOTS/<name>.png."""
        os.makedirs(SHOTS, exist_ok=True)
        r = await self.cmd("Page.captureScreenshot", format="png")
        with open(os.path.join(SHOTS, name + ".png"), "wb") as f:
            f.write(base64.b64decode(r["data"]))

    async def close(self):
        urllib.request.urlopen(f"http://127.0.0.1:{self.port}/json/close/{self.id}")


# how the fake provider's identities are labelled: the name beside the stable id (review r24, R24-06)
HF = "alice (Hugging Face #hf-sub-1)"
GH = "alice-gh (GitHub #4242)"


async def creds(tab):
    return await tab.js("fetch('/api/v1/me').then(r=>r.ok?r.json():null).then(j=>j&&j.creds.map(c=>[c.kind,c.label]))")


async def legit():
    """'Sign in another way' with a provider from the create-or-link screen still adds the login."""
    t = await Tab.new()
    await t.nav(APP + "/#view=login")
    await t.js("location.href='/auth/ext/hf/start'")  # the primary button: a same-origin navigation
    await asyncio.sleep(3)
    check("No modgrad account uses this Hugging Face login" in await t.text(), "legit: HF login unknown, create-or-link shown")
    await t.click("Create an account", 3)
    check(await creds(t) == [["huggingface", HF]], "legit: account created with Hugging Face")
    await t.js("fetch('/api/v1/auth/logout',{method:'POST'})")
    await t.nav(APP + "/#view=login")
    await t.js("location.href='/auth/ext/github/start'")
    await asyncio.sleep(3)
    check("GitHub login" in await t.text() and len(await t.marker() or "") == 43, "legit: GitHub login waits; this tab holds a nonce")
    check("n=" not in await t.js("location.href"), "legit: the ticket is gone from the URL")
    check(await t.js("(()=>{const b=document.querySelector('.createlink bdi.extname');return !!b&&b.textContent===%s&&getComputedStyle(b).overflowWrap==='anywhere'})()" % json.dumps(GH)),
          "legit: the provider's name and id are their own <bdi>, wrapped anywhere")
    await t.click("Sign in another way", 1)
    t.events.clear()
    check(await t.click("Continue with Hugging Face", 4), "legit: the screen offers Hugging Face")
    await t.drain()
    starts = [urllib.parse.urlsplit(m["params"]["request"]["url"]) for m in t.events
              if m["method"] == "Network.requestWillBeSent" and "/auth/ext/hf/start" in m["params"]["request"]["url"]]
    tok = [urllib.parse.parse_qs(u.query).get("pending", [""])[0] for u in starts]
    check(len(tok) == 1 and len(tok[0]) == 43, f"legit: the continuation starts with a one-use token, not pending=1 (r27; {tok})")
    await t.nav(APP + "/#view=account", 3)
    txt = await t.text()
    check(f"Add the GitHub login {GH} to this account?" in txt, "legit: back signed in, asked to add the GitHub login (name and id)")
    confirm = "[...document.querySelectorAll('h3.psub')].some(h=>h.textContent.trim()===\"Confirm it's you\")"
    check(await t.js(confirm) is False, "legit: a fresh session's account page has no \"Confirm it's you\" section")
    await t.click("Add it", 3)
    check(await creds(t) == [["huggingface", HF], ["github", GH]], "legit: GitHub login added")
    # an action refused with `reauth` brings the section up (a stale session, played by the server's answer)
    await t.js("""(()=>{const f=window.fetch;window.fetch=(u,o)=>/(^|\\/)api\\/v1\\/me$/.test(String(u))&&o&&o.method==='PATCH'?Promise.resolve(new Response(JSON.stringify({code:'reauth',error:'confirm'}),{status:403,headers:{'content-type':'application/json'}})):f(u,o)})()""")
    await t.js("(()=>{const i=document.querySelector('input[aria-label=\"public handle\"]');i.value='r23-handle';i.dispatchEvent(new Event('input',{bubbles:true}))})()")
    await t.js("document.querySelector('button[aria-label=\"set the public handle\"]').click()")
    await asyncio.sleep(1)
    check(await t.js(confirm) is True, "legit: after a `reauth` answer the account page shows \"Confirm it's you\"")
    # undo, so that `shared` and `planted` find the GitHub login unknown again (fresh session: may remove)
    gid = await t.js("fetch('/api/v1/me').then(r=>r.json()).then(j=>j.creds.find(c=>c.kind==='github').id)")
    await t.js(f"fetch('/api/v1/me/creds/'+encodeURIComponent({json.dumps(gid)}),{{method:'DELETE'}}).then(r=>r.status)")
    await t.js("fetch('/api/v1/auth/logout',{method:'POST'})")
    await t.close()


async def shared():
    """R22-01: Mallory leaves her GitHub waiting; the victim's own sign-in in a new tab is not told of it."""
    m = await Tab.new(APP + "/#view=login")
    await asyncio.sleep(2)
    await m.js("location.href='/auth/ext/github/start'")
    await asyncio.sleep(3)
    check("alice-gh" in await m.text(), "shared: Mallory's GitHub login waits in her tab")
    await m.close()
    v = await Tab.new(APP + "/#view=login")
    await asyncio.sleep(2)
    await v.js("location.href='/auth/ext/hf/start'")
    await asyncio.sleep(3)
    url = await v.js("location.href")
    check("ext=pending" not in url and "n=" not in url, f"shared: victim's tab comes back without a hint ({url})")
    check(not await v.marker(), "shared: no nonce in the victim's tab")
    check("alice-gh" not in await v.text(), "shared: the login page does not show Mallory's login")
    await v.nav(APP + "/#view=account", 3)
    check("Add the GitHub login" not in await v.text(), "shared: the account page does not ask to add it")
    st = await v.js("fetch('/api/v1/auth/ext/link',{method:'POST'}).then(r=>r.status)")
    check(st == 404, f"shared: linking without the nonce is refused ({st})")
    check(await creds(v) == [["huggingface", HF]], "shared: nothing was added")
    await v.js("fetch('/api/v1/auth/logout',{method:'POST'})")
    await v.close()


async def planted():
    """R22-02: a link to #view=login&ext=pending does not show the waiting login."""
    m = await Tab.new(APP + "/#view=login")
    await asyncio.sleep(2)
    await m.js("location.href='/auth/ext/github/start'")
    await asyncio.sleep(3)
    await m.close()
    t = await Tab.new()
    await t.nav(APP + "/#view=login&ext=pending")
    check(not await t.marker(), "planted: the link sets no nonce")
    check("No modgrad account uses" not in await t.text(), "planted: the create-or-link screen is not shown")
    fake = "A" * 43
    await t.nav(APP + f"/#view=login&ext=pending&n={fake}")
    st = await t.js("fetch('/api/v1/auth/ext/pending',{headers:{'X-Mg-Ext-Nonce':'%s'}}).then(r=>r.status)" % fake)
    check(st == 404 and "No modgrad account uses" not in await t.text(), f"planted: a made-up nonce is refused ({st})")
    await t.close()


async def history():
    """R23-01 (a): a first-time GitHub login left on the create-or-link screen, tab closed; the next
    person opens the callback's URL from the browser's history. Its ticket was spent when the page
    loaded: nothing is shown, nothing can be created."""
    v = await Tab.new(APP + "/#view=login")
    await asyncio.sleep(2)
    await v.js("fetch('/api/v1/auth/logout',{method:'POST'})")
    await v.js("location.href='/auth/ext/github/start'")
    await asyncio.sleep(3)
    loc = await v.callback_location()
    url = await v.js("location.href")
    nonce = await v.marker()
    check(bool(loc) and "ext=pending&n=" in loc, f"history: the callback sent a ticket in the fragment ({loc})")
    ticket = loc.split("n=", 1)[1].split("&")[0] if loc else ""
    check("n=" not in url and "ext=pending" not in url, f"history: the page removed it from the URL ({url})")
    check(len(nonce or "") == 43 and nonce != ticket, "history: the tab holds a claimed nonce, not the ticket")
    check("No modgrad account uses this GitHub login" in await v.text(), "history: the victim's tab shows create-or-link")
    await v.close()
    a = await Tab.new()
    await a.nav(loc or APP, 3)
    check(not await a.marker(), "history: the replayed URL gives the tab no nonce")
    txt = await a.text()
    check("No modgrad account uses" not in txt and "Create an account" not in txt, "history: the replayed URL shows nothing")
    st = await a.js("fetch('/api/v1/auth/ext/pending/claim',{method:'POST',headers:{'X-Mg-Ext-Nonce':%s}}).then(r=>r.status)" % json.dumps(ticket))
    check(st == 404, f"history: the spent ticket claims nothing ({st})")
    st = await a.js("fetch('/api/v1/auth/ext/create',{method:'POST',headers:{'X-Mg-Ext-Nonce':%s}}).then(r=>r.status)" % json.dumps(ticket))
    check(st == 404 and await creds(a) is None, f"history: no account is created with it ({st})")
    # tidy: forget the waiting login so the next scenario starts clean
    await a.js("fetch('/api/v1/auth/ext/pending',{method:'DELETE'})")
    await a.close()


async def planted_own():
    """R23-01 (b): Mallory's own GitHub login waits; she plants its URL (spent ticket) or her claimed
    nonce in a tab. Neither shows it, and the victim's ordinary sign-in there ends it."""
    m = await Tab.new(APP + "/#view=login")
    await asyncio.sleep(2)
    await m.js("location.href='/auth/ext/github/start'")
    await asyncio.sleep(3)
    loc = await m.callback_location()
    nonce = await m.marker()
    check(bool(loc) and len(nonce or "") == 43, "planted_own: Mallory's login waits; her tab claimed it")
    await m.close()
    t = await Tab.new()
    for what, url in [("her callback URL", loc or APP), ("her nonce in a URL", APP + f"/#view=login&ext=pending&n={nonce}")]:
        await t.nav(url, 3)
        check(not await t.marker() and "No modgrad account uses" not in await t.text(), f"planted_own: {what} shows nothing")
    # the victim presses "Continue with Hugging Face" in that tab (no continuation)
    await t.nav(APP + "/#view=login", 2)
    await t.js("location.href='/auth/ext/hf/start'")
    await asyncio.sleep(3)
    await t.nav(APP + "/#view=account", 3)
    check("Add the GitHub login" not in await t.text(), "planted_own: the account page does not ask to add it")
    # even sent with Mallory's nonce, it is gone server side (the page keeps a nonce in memory only, so
    # there is no storage to copy it into: review r24, R24-01)
    st = await t.js("fetch('/api/v1/auth/ext/pending',{headers:{'X-Mg-Ext-Nonce':%s}}).then(r=>r.status)" % json.dumps(nonce or ""))
    check(st == 404 and "Add the GitHub login" not in await t.text(), f"planted_own: the victim's sign-in ended the waiting login ({st})")
    check(await creds(t) == [["huggingface", HF]], "planted_own: nothing was added")
    await t.js("fetch('/api/v1/auth/logout',{method:'POST'})")
    await t.close()


async def first_github(t):
    """A signed-out first-time GitHub sign-in in tab `t`, to its create-or-link screen: its nonce."""
    await t.nav(APP + "/#view=login", 2)
    await t.js("fetch('/api/v1/auth/logout',{method:'POST'})")
    await t.js("location.href='/auth/ext/github/start'")
    await t.pause(3)
    nonce = await t.marker()
    txt = await t.text()
    check("No modgrad account uses this GitHub login" in txt and len(nonce or "") == 43, "the GitHub login waits; the tab holds a nonce")
    check("This GitHub login was used just now in this browser" in txt, "the signed-out create-or-link screen says when the login was used (r26)")
    return nonce


async def reload():
    """R24-01: the nonce is in the page's memory only. Reloading the create-or-link screen loses the
    login: the page says the sign-in was interrupted, offers no Create, and the login has ended."""
    t = await Tab.new()
    nonce = await first_github(t)
    await t.js("location.reload()")
    await asyncio.sleep(3)
    txt = await t.text()
    check(not await t.marker(), "reload: the reloaded page holds no nonce")
    check(INTERRUPTED in txt, "reload: the page says the sign-in was interrupted")
    check("Create an account" not in txt and "No modgrad account uses" not in txt, "reload: Create is not offered")
    st = await t.js("fetch('/api/v1/auth/ext/pending',{headers:{'X-Mg-Ext-Nonce':%s}}).then(r=>r.status)" % json.dumps(nonce or ""))
    check(st == 404, f"reload: the waiting login ended server side; the old nonce finds nothing ({st})")
    await t.nav(APP + "/#view=login", 2)
    await t.js("location.reload()")
    await asyncio.sleep(3)
    check(INTERRUPTED not in await t.text(), "reload: said once; a later reload is a plain sign-in page")
    await t.close()


async def methods_down():
    """R24-05: the page claims its ticket before /auth/methods, so a failed /auth/methods leaves no
    ticket usable in the history row."""
    t = await Tab.new()
    await t.nav(APP + "/#view=login", 2)
    await t.js("fetch('/api/v1/auth/logout',{method:'POST'})")
    await t.cmd("Network.setBlockedURLs", urls=["*/api/v1/auth/methods*"])
    await t.js("location.href='/auth/ext/github/start'")
    await asyncio.sleep(3)
    loc = await t.callback_location()
    ticket = loc.split("n=", 1)[1].split("&")[0] if loc and "n=" in loc else ""
    check(len(ticket) == 43, f"methods_down: the callback sent a ticket ({loc})")
    await t.cmd("Network.setBlockedURLs", urls=[])
    st = await t.js("fetch('/api/v1/auth/ext/pending/claim',{method:'POST',headers:{'X-Mg-Ext-Nonce':%s}}).then(r=>r.status)" % json.dumps(ticket))
    check(st == 404, f"methods_down: the page spent the ticket though /auth/methods failed ({st})")
    await t.js("fetch('/api/v1/auth/ext/pending',{method:'DELETE'})")
    await t.close()


async def pending_status(t, nonce):
    return await t.js("fetch('/api/v1/auth/ext/pending',{headers:{'X-Mg-Ext-Nonce':%s}}).then(r=>r.status)" % json.dumps(nonce or ""))


async def hold_provider(t):
    """Requests to the provider wait (the person stops at its login page); `release_provider` fails them."""
    await t.cmd("Fetch.enable", patterns=[{"urlPattern": IDP + "/*", "requestStage": "Request"}]
                + ([{"urlPattern": APP + "/*", "resourceType": "Document", "requestStage": "Response"}] if t.strip_cache else []))


async def release_provider(t):
    """Fail the held provider requests (as if its page never finished); keep stripping app documents."""
    await t.drain()
    for m in [m for m in t.events if m["method"] == "Fetch.requestPaused" and m["params"]["request"]["url"].startswith(IDP)]:
        t.events.remove(m)
        await t.cmd("Fetch.failRequest", requestId=m["params"]["requestId"], errorReason="ConnectionRefused")
    if t.strip_cache:
        await t.strip_document_cache()
    else:
        await t.cmd("Fetch.disable")


async def back_to(t):
    """Back in tab `t` to the create-or-link page; True if it came from the back/forward cache."""
    t.events.clear()
    await t.js("history.back()")
    await t.pause(3)
    await t.drain()
    return not any(m["method"] == "Network.requestWillBeSent" and m["params"].get("type") == "Document" for m in t.events)


async def check_interrupted(t, nonce, what):
    txt = await t.text()
    check(INTERRUPTED in txt, f"{what}: the page says the sign-in was interrupted")
    check("Create an account" not in txt and "No modgrad account uses" not in txt, f"{what}: Create is not offered")
    st = await pending_status(t, nonce)
    check(st == 404, f"{what}: the waiting login ended server side; the old nonce finds nothing ({st})")


async def bfcache():
    """R25-01: the nonce is in the page's memory, and the back/forward cache keeps that memory. Leaving the
    create-or-link page in the same tab and coming Back must not bring the waiting login back: the page
    says the sign-in was interrupted, offers no Create, and the login has ended. Two ways to leave it:
    "sign in another way" to a provider whose page the person does not finish (B1), and another site (B4).
    Run as served, then with the shell's no-store removed so that Back is a back/forward cache restore."""
    for strip in (False, True):
        how = "bfcache stripped" if strip else "bfcache"
        for leave in ("provider", "site"):
            what = f"{how} {leave}"
            t = await Tab.new()
            if strip:
                await t.strip_document_cache()
            nonce = await first_github(t)
            if leave == "provider":
                await hold_provider(t)
                await t.click("Sign in another way", 1)
                await t.click("Continue with Hugging Face", 2)
                await release_provider(t)
                await t.pause(1)
                url = await t.js("location.href")
                check(not (url or "").startswith(APP), f"{what}: the tab left the app for the provider ({url})")
            else:
                await t.nav(IDP + "/nothing-here", 2)
            restored = await back_to(t)
            print(f"     {what}: Back was a {'back/forward cache restore' if restored else 'new document load'}")
            if strip:
                check(restored, f"{what}: without no-store, Back restores the page from the back/forward cache")
            await check_interrupted(t, nonce, what)
            if t.strip_cache:
                await t.cmd("Fetch.disable")
            await t.close()
    # the accepted side effect: Back onto the old create-or-link page after a provider continuation
    # brought a new one also ends the newer waiting login (the DELETE needs only the pending cookie)
    await legit_signin_hf()
    t = await Tab.new()
    await t.strip_document_cache()
    await first_github(t)
    await t.click("Sign in another way", 1)
    await t.click("Continue with Hugging Face", 4)
    await t.nav(APP + "/#view=account", 3)
    check("Add the GitHub login" in await t.text(), "bfcache continuation: back signed in, asked to add the GitHub login")
    restored = False
    for _ in range(4):  # back past the account page and the provider's redirects to the old page
        restored = await back_to(t)
        if "No modgrad account uses" in await t.text() or INTERRUPTED in await t.text():
            break
    print(f"     bfcache continuation: Back was a {'back/forward cache restore' if restored else 'new document load'}")
    check(INTERRUPTED in await t.text() and "Create an account" not in await t.text(), "bfcache continuation: the old page says interrupted")
    await t.nav(APP + "/#view=account", 3)
    check("Add the GitHub login" not in await t.text(), "bfcache continuation: the newer waiting login ended too (accepted)")
    await t.cmd("Fetch.disable")
    await t.js("fetch('/api/v1/auth/logout',{method:'POST'})")
    await t.close()


async def legit_signin_hf():
    """Make sure the Hugging Face login has an account (legit made one; standalone runs make it here)."""
    t = await Tab.new()
    await t.nav(APP + "/#view=login", 2)
    await t.js("fetch('/api/v1/auth/logout',{method:'POST'})")
    await t.js("location.href='/auth/ext/hf/start'")
    await t.pause(3)
    if "No modgrad account uses this Hugging Face login" in await t.text():
        await t.click("Create an account", 3)
    await t.js("fetch('/api/v1/auth/logout',{method:'POST'})")
    await t.close()


async def denied():
    """R25-04: a provider denial (or cancel) during "sign in another way" ends the waiting login, and the
    message says so: the GitHub sign-in has to be started again."""
    t = await Tab.new()
    nonce = await first_github(t)
    t.events.clear()
    await hold_provider(t)
    await t.click("Sign in another way", 1)
    await t.click("Continue with Hugging Face", 2)
    await t.drain()
    auth = next((m["params"]["request"]["url"] for m in t.events if m["method"] == "Network.requestWillBeSent" and m["params"]["request"]["url"].startswith(IDP)), "")
    await release_provider(t)
    state = urllib.parse.parse_qs(urllib.parse.urlsplit(auth).query).get("state", [""])[0]
    check(bool(state), "denied: the continuation reached the provider with its flow's state")
    # the provider answers "denied" for this flow, as Hugging Face and GitHub do when the person cancels
    await t.nav(APP + "/auth/ext/hf/callback?error=access_denied&state=" + urllib.parse.quote(state), 3)
    txt = await t.text()
    check("You chose not to continue" in txt, "denied: the page says the person chose not to continue")
    check("start the GitHub sign-in again" in txt, "denied: and that the GitHub login has to be started again")
    check("Create an account" not in txt, "denied: Create is not offered")
    st = await pending_status(t, nonce)
    check(st == 404, f"denied: the waiting login ended server side ({st})")
    await t.close()


async def leave():
    """R26-01: leaving the create-or-link screen for another view of the app is the same document, so
    no reload or `pageshow` sees it; the next person's "sign in" (or Back over a pushed hash) brought
    Create back. Leaving the sign-in for any other view ends the waiting login. A provider continuation
    that lands on the board it keeps is not leaving: there the login still waits, and is added."""
    # (C2) a header view tab, then "sign in"
    t = await Tab.new()
    nonce = await first_github(t)
    tab = await t.js("(()=>{const a=[...document.querySelectorAll('nav.tabs a')][0];if(!a)return null;a.click();return a.textContent})()")
    await t.pause(1.5)
    check(bool(tab) and "Create an account" not in await t.text(), f"leave tab: the header tab ({tab}) shows another view")
    check(await pending_status(t, nonce) == 404, "leave tab: leaving ended the waiting login at once")
    await t.click("sign in", 1.5)
    await check_interrupted(t, nonce, "leave tab")
    st = await t.js("fetch('/api/v1/auth/ext/create',{method:'POST',headers:{'X-Mg-Ext-Nonce':%s}}).then(r=>r.status)" % json.dumps(nonce or ""))
    check(st == 404 and await creds(t) is None, f"leave tab: no account can be created with it ({st})")
    await t.close()
    # (C7) a pushed hash entry, then Back to the sign-in (popstate, same document)
    t = await Tab.new()
    nonce = await first_github(t)
    await t.js("location.hash='#view=runs'")
    await t.pause(1.5)
    await t.js("history.back()")
    await t.pause(2)
    check("view=login" in (await t.js("location.href") or ""), "leave hash: Back is on the sign-in again")
    await check_interrupted(t, nonce, "leave hash")
    await t.close()
    # (r27) leaving before the page's claim is answered: the claim lands on another view, where the leave
    # rule had no nonce to end yet; the page ends the login when the claim lands
    t = await Tab.new()
    await t.nav(APP + "/#view=login", 2)
    await t.js("fetch('/api/v1/auth/logout',{method:'POST'})")
    await t.cmd("Fetch.enable", patterns=[{"urlPattern": APP + "/api/v1/auth/ext/pending/claim*", "requestStage": "Response"}])
    t.events.clear()
    await t.js("location.href='/auth/ext/github/start'")
    await t.pause(3)
    held = [m for m in t.events if m["method"] == "Fetch.requestPaused"]
    check(len(held) == 1, f"leave pre-claim: the page's claim is held ({len(held)})")
    nonce = None
    if held:
        await t.js("location.hash='#view=runs'")
        await t.pause(0.5)
        rid = held[0]["params"]["requestId"]
        b = await t.cmd("Fetch.getResponseBody", requestId=rid)
        raw = base64.b64decode(b["body"]).decode() if b.get("base64Encoded") else b["body"]
        nonce = json.loads(raw).get("nonce")
        t.events.remove(held[0])
        await t.cmd("Fetch.continueResponse", requestId=rid)
    await t.cmd("Fetch.disable")
    await t.pause(2)
    check(len(nonce or "") == 43 and await pending_status(t, nonce) == 404, "leave pre-claim: the claim landed on another view and the login ended")
    await t.js("location.hash='#view=login'")
    await t.pause(1.5)
    txt = await t.text()
    check(INTERRUPTED in txt and "Create an account" not in txt, "leave pre-claim: the sign-in says interrupted, no Create")
    await t.close()
    # the provider continuation landing on the board it keeps (`next=board:anon-…`) keeps the login
    await legit_signin_hf()
    t = await Tab.new()
    await t.nav(APP + "/#view=login", 2)
    await t.js("sessionStorage.setItem('obs-claim-intent','anon-k3j9x2')")
    old = await first_github(t)
    await t.click("Sign in another way", 1)
    await t.click("Continue with Hugging Face", 4)
    url = await t.js("location.href") or ""
    nonce = await t.marker()
    check("project=anon-k3j9x2" in url and "view=" not in url, f"leave board: the continuation landed on the board ({url})")
    check(len(nonce or "") == 43 and nonce != old and await pending_status(t, nonce) == 200, "leave board: the login still waits there, with a new nonce")
    await t.click("alice", 1)  # the account menu (its label is the account's first credential)
    await t.click("account and credentials", 2)
    txt = await t.text()
    check(f"Add the GitHub login {GH} to this account?" in txt, "leave board: the account page asks to add it")
    check("This GitHub login was used" in txt and USED in txt, "leave board: the add prompt says when the login was used in this browser")
    await t.click("Add it", 3)
    check(await creds(t) == [["huggingface", HF], ["github", GH]], "leave board: GitHub login added")
    # undo, so that later scenarios find the GitHub login unknown again (fresh session: may remove)
    gid = await t.js("fetch('/api/v1/me').then(r=>r.json()).then(j=>j.creds.find(c=>c.kind==='github').id)")
    await t.js(f"fetch('/api/v1/me/creds/'+encodeURIComponent({json.dumps(gid)}),{{method:'DELETE'}}).then(r=>r.status)")
    await t.js("sessionStorage.removeItem('obs-claim-intent')")
    await t.js("fetch('/api/v1/auth/logout',{method:'POST'})")
    await t.close()


async def othertab():
    """R27-01: the provider continuation was bound to the browser, not the tab: any page of the app in the
    same browser that navigated to `start?pending=1` took the waiting login (also after its tab was closed),
    got a new nonce and could add it to its own account. Now the start needs a one-use token only the tab
    holding the nonce can get: the other tab's sign-in is a plain one, which ends the waiting login."""
    global as_address
    as_address = "10.27.0.1"  # past the per-address start limit `all` has used up (one browser all the same)
    try:
        await othertab_run()
    finally:
        as_address = None


async def othertab_run():
    await legit_signin_hf()  # the Hugging Face login has an account (Mallory's, here)
    for how, pending in (("flag", "1"), ("made-up token", "A" * 43)):
        what = f"othertab {how}"
        v = await Tab.new()
        vn = await first_github(v)
        await v.close()  # the victim closes the tab: nothing is sent
        await asyncio.sleep(1)
        m = await Tab.new(APP + "/")
        await m.pause(2.5)
        check(not await m.marker() and "Create an account" not in await m.text(), f"{what}: the new tab holds no nonce and offers no Create")
        st = await m.js("fetch('/api/v1/auth/ext/pending/continue',{method:'POST'}).then(r=>r.status)")
        check(st == 404, f"{what}: no continuation token without the nonce ({st})")
        check(await pending_status(m, vn) == 200, f"{what}: the victim's login still waits, its nonce works")
        await m.js(f"location.assign('/auth/ext/hf/start?next=account&pending={pending}')")
        await m.pause(4)
        url = await m.js("location.href") or ""
        txt = await m.text()
        check(url.endswith("/#view=account") and not await m.marker(), f"{what}: back signed in on the account page, no nonce ({url})")
        check("Add the GitHub login" not in txt and "Add it" not in txt, f"{what}: not asked to add the GitHub login")
        check(await pending_status(m, vn) == 404, f"{what}: the plain sign-in ended the waiting login")
        check(await creds(m) == [["huggingface", HF]], f"{what}: nothing was added")
        await m.js("fetch('/api/v1/auth/logout',{method:'POST'})")
        await m.close()


def cli_project(address):
    """A project made as curl makes one (POST /api/v1/projects), with one run that logged a row (so its board
    shows the project header, not the waiting panel): {project, token, claim, …}. Not from the browser, so the
    browser holds none of its tokens. `address`: X-Real-IP (believed from loopback), past the per-address
    limit on new anonymous projects."""
    req = urllib.request.Request(APP + "/api/v1/projects", data=b'{"name": "cli"}', method="POST",
                                 headers={"Content-Type": "application/json", "X-Real-IP": address})
    p = json.load(urllib.request.urlopen(req))
    for path, body in (("log", b'{"step": 1, "loss": 0.5}'), ("finish", b"{}")):
        urllib.request.urlopen(urllib.request.Request(APP + "/api/v1/runs/r1/" + path, data=body, method="POST",
                                                      headers={"Content-Type": "application/json", "Authorization": "Bearer " + p["token"]}))
    return p


HEADER = "(() => { const b = document.querySelector('.projbar'); return b ? b.innerText : null })()"
CLAIM_FIELD = ("(()=>{const i=document.querySelector('input[aria-label=\"claim link or project token\"]');if(!i)return false;"
               "i.value=%s;i.dispatchEvent(new Event('input',{bubbles:true}));"
               "document.querySelector('button[aria-label=\"claim the project\"]').click();return true})()")


async def board_header(t, project):
    """Open `project`'s board in `t` (a fresh document) and return its header's text (None: no header)."""
    await t.nav(APP + "/#project=" + project, 1)
    await t.js("location.reload()")
    await t.pause(4)
    return await t.js(HEADER)


async def my_projects(t):
    return await t.js("fetch('/api/v1/me').then(r=>r.ok?r.json():null).then(j=>j&&j.projects.map(p=>p.name))") or []


async def claim():
    """A command-line project claimed from the browser: the claim link, the board header, the account page."""
    p = cli_project("10.40.0.1")
    project, claim_url = p["project"], p["claim"]
    secret = claim_url.rsplit("/", 1)[1]
    t = await Tab.new()
    await t.nav(APP + "/#view=login", 2)
    await t.js("fetch('/api/v1/auth/logout',{method:'POST'})")
    await t.nav(claim_url, 3)
    url = await t.js("location.href") or ""
    txt = await t.text()
    check(url.endswith("/#view=claim") and secret not in url, f"claim: the claim link lands on the claim page, its token out of the URL ({url})")
    check(project in txt and "claim a project" in txt.lower() and "becomes private" in txt, "claim: the page names the project and says what claiming does")
    check("Continue with Hugging Face" in txt and "Claim this project" not in txt, "claim: signed out, it offers sign-in, not the claim button")
    held = await t.js("Object.keys(sessionStorage).filter(k=>k.startsWith('obs-anon-token:')).length")
    check(held == 0, "claim: the tab holds no project token (made from the command line)")
    await t.shot("claim-1-page-signed-out")
    hdr = await board_header(t, project)
    check(bool(hdr) and "Unclaimed" in hdr, f"claim: the board header says Unclaimed ({hdr!r})")
    await t.shot("claim-2-board-unclaimed")
    await t.nav(APP + "/#view=claim", 1)
    await t.js("location.reload()")
    await t.pause(3)
    t.events.clear()
    check(await t.click("Continue with Hugging Face", 4), "claim: Continue with Hugging Face")
    await t.drain()
    reqs = [m["params"]["request"] for m in t.events if m["method"] == "Network.requestWillBeSent"]
    starts = [r["url"] for r in reqs if "/auth/ext/hf/start" in r["url"]]
    check(len(starts) == 1 and urllib.parse.parse_qs(urllib.parse.urlsplit(starts[0]).query).get("next") == ["board:" + project] and secret not in starts[0],
          f"claim: the sign-in starts with the fixed next=board:<project>, no token ({starts})")
    if "No modgrad account uses this Hugging Face login" in await t.text():
        await t.click("Create an account", 3)
        await t.drain()
        reqs = [m["params"]["request"] for m in t.events if m["method"] == "Network.requestWillBeSent"]
    mine = await my_projects(t)
    check(project in mine, f"claim: signed in, the project is the account's ({mine})")
    check(not any(secret in r["url"] for r in reqs), "claim: no request URL carried the claim token")
    hdr = await board_header(t, project)
    check(hdr is not None and "Unclaimed" not in hdr, f"claim: the board header no longer says Unclaimed ({hdr!r})")
    await t.shot("claim-3-board-claimed")
    st = await t.js("fetch('/api/v1/claim/peek',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({token:%s})}).then(r=>r.status)" % json.dumps(secret))
    check(st == 404, f"claim: the claim link is spent ({st})")
    check(await t.js("sessionStorage.getItem('obs-claim-link')") in ("", None), "claim: the tab forgot the spent claim link")

    # signed in, the claim page's own button claims it and opens the board
    c = cli_project("10.40.0.4")
    await t.nav(c["claim"], 3)
    txt = await t.text()
    check(c["project"] in txt and "Claim this project" in txt and "Continue with Hugging Face" not in txt, "claim: signed in, the page offers Claim this project")
    await t.shot("claim-6-page-signed-in")
    await t.click("Claim this project", 4)
    check(c["project"] in await my_projects(t), "claim: the page's button claimed it")
    url = await t.js("location.href") or ""
    hdr = await t.js(HEADER)
    check(url.endswith("#project=" + c["project"]) and hdr is not None and "Unclaimed" not in hdr, f"claim: and opened its board, claimed ({url}, {hdr!r})")

    # the board header claims at once for a signed-in viewer whose tab holds the project's token
    q = cli_project("10.40.0.2")
    await t.js("sessionStorage.setItem(%s, %s)" % (json.dumps("obs-anon-token:" + q["project"]), json.dumps(q["token"])))
    hdr = await board_header(t, q["project"])
    check(bool(hdr) and "Unclaimed" in hdr and "Claim it" in hdr and "Sign in" not in hdr, f"claim: signed in, the header offers Claim it ({hdr!r})")
    await t.shot("claim-4-header-claim-it")
    await t.click("Claim it", 2)
    check(q["project"] in await my_projects(t), "claim: the header's Claim it claimed it")
    hdr = await t.js(HEADER)
    check(hdr is not None and "Unclaimed" not in hdr, f"claim: and the header no longer says Unclaimed ({hdr!r})")

    # the account page's field takes the claim link (or the token)
    r = cli_project("10.40.0.3")
    await t.nav(APP + "/#view=account", 1)
    await t.js("location.reload()")
    await t.pause(3)
    ok = await t.js(CLAIM_FIELD % json.dumps(r["claim"]))
    await t.pause(2)
    check(bool(ok) and r["project"] in await my_projects(t), "claim: the account page's field claimed it by its claim link")
    check(r["claim"].rsplit("/", 1)[1] not in (await t.js("location.href") or ""), "claim: the token never reached the URL")
    await t.shot("claim-5-account-claimed")
    ok = await t.js(CLAIM_FIELD % json.dumps("obsp_" + "0" * 48))
    await t.pause(2)
    check(bool(ok) and "not a live claim link or token" in await t.text(), "claim: a wrong token is refused with one message")
    await t.js("fetch('/api/v1/auth/logout',{method:'POST'})")
    await t.close()


def start_chromium(profile, *extra):
    p = subprocess.Popen([CHROMIUM, "--headless=new", "--disable-extensions", f"--remote-debugging-port={RESTORE_PORT}",
                          f"--user-data-dir={profile}", "--no-first-run", "--no-default-browser-check", *extra],
                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    for _ in range(100):
        try:
            urllib.request.urlopen(f"http://127.0.0.1:{RESTORE_PORT}/json/version", timeout=1)
            return p
        except OSError:
            time.sleep(0.2)
    p.kill()
    raise RuntimeError("chromium did not start")


def stop_chromium(p):
    """SIGTERM by PID (a browser closed, not crashed: it writes its session for restore), then wait."""
    os.kill(p.pid, signal.SIGTERM)
    try:
        p.wait(15)
    except subprocess.TimeoutExpired:
        os.kill(p.pid, signal.SIGKILL)
        p.wait()


async def restore():
    """R24-01: a first-time GitHub login left on the create-or-link screen; the browser is closed and
    started again with "continue where you left off" (same profile, --restore-last-session). The
    restored tab brings back its sessionStorage and the pending cookie, but no nonce: it must not offer
    Create to the next person, and the waiting login ends."""
    d = tempfile.mkdtemp(prefix="obs-r24-restore-")
    p = None
    try:
        p = start_chromium(d, "about:blank")
        t = await Tab.new(APP + "/#view=login", RESTORE_PORT)
        await asyncio.sleep(2)
        nonce = await first_github(t)
        await asyncio.sleep(2)  # let the browser write its session
        await t.ws.close()
        stop_chromium(p)
        p = start_chromium(d, "--restore-last-session")
        await asyncio.sleep(4)
        tabs = json.load(urllib.request.urlopen(f"http://127.0.0.1:{RESTORE_PORT}/json/list"))
        mine = [x for x in tabs if x.get("type") == "page" and x.get("url", "").startswith(APP)]
        check(bool(mine), f"restore: the tab came back ({[x.get('url') for x in tabs]})")
        if mine:
            r = await Tab.attach(mine[0], RESTORE_PORT)
            txt = await r.text()
            check(INTERRUPTED in txt, "restore: the restored tab says the sign-in was interrupted")
            check("Create an account" not in txt and "No modgrad account uses" not in txt, "restore: Create is not offered")
            st = await r.js("fetch('/api/v1/auth/ext/pending',{headers:{'X-Mg-Ext-Nonce':%s}}).then(r=>r.status)" % json.dumps(nonce or ""))
            check(st == 404, f"restore: the waiting login ended server side; the pre-restart nonce finds nothing ({st})")
            st = await r.js("fetch('/api/v1/auth/ext/create',{method:'POST'}).then(r=>r.status)")
            check(st == 404 and await creds(r) is None, f"restore: no account can be created from it ({st})")
            await r.ws.close()
    finally:
        if p:
            stop_chromium(p)
        shutil.rmtree(d, ignore_errors=True)


async def all_():
    await legit()
    await shared()
    await planted()
    await history()
    await planted_own()
    await reload()
    await methods_down()
    await restore()
    await bfcache()
    await denied()
    await leave()
    await othertab()
    await claim()


if __name__ == "__main__":
    name = sys.argv[1] if len(sys.argv) > 1 else "all"
    asyncio.run({"legit": legit, "shared": shared, "planted": planted, "history": history, "planted_own": planted_own,
                 "reload": reload, "methods_down": methods_down, "restore": restore, "bfcache": bfcache, "denied": denied, "leave": leave, "othertab": othertab, "claim": claim,
                 "all": all_}[name]())
    print(f"{len(failures)} failed" if failures else "all checks passed")
    sys.exit(1 if failures else 0)
