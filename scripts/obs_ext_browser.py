#!/usr/bin/env python3
"""Sign in with Hugging Face / GitHub in a real browser: the shared-browser cases of review r22
(docs/design/review-r22.md, R22-01/02), driven over the Chrome DevTools Protocol against the real
server, the real web app and a fake provider. Exits non-zero if any check fails.

Run (ports 19310-19312; everything stays on this machine):

    cargo build -p modgrad-obs-server --bin modgrad-server --example fake_idp
    (cd obs/web && npm run build)
    D=$(mktemp -d)
    target/debug/examples/fake_idp 19312 $D/broker.sock &
    target/debug/modgrad-server --root $D/root --listen 127.0.0.1:19311 \\
        --public-url http://localhost:19311 --static obs/web/dist --idp-broker-socket $D/broker.sock &
    chromium --headless=new --remote-debugging-port=19310 --user-data-dir=$D/profile about:blank &
    python3 scripts/obs_ext_browser.py all      # or one scenario: legit, shared, planted

Then stop the three processes (by their PIDs) and remove $D. Each run needs a fresh server root
and browser profile: the fake provider has one Hugging Face identity ("alice") and one GitHub
identity ("alice-gh"), and `legit` makes an account with them. `localhost` is a secure context,
so the `__Host-` cookies work over http here. Needs `pip install websockets`.

Env: OBS_CDP_PORT (19310), OBS_APP (http://localhost:19311).
"""
import asyncio
import itertools
import json
import os
import sys
import urllib.request

import websockets

PORT = int(os.environ.get("OBS_CDP_PORT", "19310"))
APP = os.environ.get("OBS_APP", "http://localhost:19311")
MARKER = "obs-ext-pending"  # the tab's nonce, obs/web/src/stores/account.ts
_ids = itertools.count(1)
failures = []


def check(ok, what):
    print(("ok   " if ok else "FAIL ") + what)
    if not ok:
        failures.append(what)


class Tab:
    @classmethod
    async def new(cls, url="about:blank"):
        req = urllib.request.Request(f"http://127.0.0.1:{PORT}/json/new?{url}", method="PUT")
        t = json.load(urllib.request.urlopen(req))
        tab = cls()
        tab.ws = await websockets.connect(t["webSocketDebuggerUrl"], max_size=1 << 24)
        tab.id = t["id"]
        await tab.cmd("Page.enable")
        await tab.cmd("Runtime.enable")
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

    async def nav(self, url, wait=2.5):
        await self.cmd("Page.navigate", url=url)
        await asyncio.sleep(wait)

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
        await asyncio.sleep(wait)
        return r

    async def marker(self):
        return await self.js(f"sessionStorage.getItem('{MARKER}')")

    async def close(self):
        urllib.request.urlopen(f"http://127.0.0.1:{PORT}/json/close/{self.id}")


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
    check(await creds(t) == [["huggingface", "alice"]], "legit: account created with Hugging Face")
    await t.js("fetch('/api/v1/auth/logout',{method:'POST'})")
    await t.nav(APP + "/#view=login")
    await t.js("location.href='/auth/ext/github/start'")
    await asyncio.sleep(3)
    check("GitHub login" in await t.text() and len(await t.marker() or "") == 43, "legit: GitHub login waits; this tab holds a nonce")
    await t.click("Sign in another way", 1)
    check(await t.click("Continue with Hugging Face", 4), "legit: the screen offers Hugging Face")
    await t.nav(APP + "/#view=account", 3)
    txt = await t.text()
    check("Add the GitHub login alice-gh to this account?" in txt, "legit: back signed in, asked to add the GitHub login")
    await t.click("Add it", 3)
    check(await creds(t) == [["huggingface", "alice"], ["github", "alice-gh"]], "legit: GitHub login added")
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
    check(st == 403, f"shared: linking without the nonce is refused ({st})")
    check(await creds(v) == [["huggingface", "alice"]], "shared: nothing was added")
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
    check(st == 403 and "No modgrad account uses" not in await t.text(), f"planted: a made-up nonce is refused ({st})")
    await t.close()


async def all_():
    await legit()
    await shared()
    await planted()


if __name__ == "__main__":
    name = sys.argv[1] if len(sys.argv) > 1 else "all"
    asyncio.run({"legit": legit, "shared": shared, "planted": planted, "all": all_}[name]())
    print(f"{len(failures)} failed" if failures else "all checks passed")
    sys.exit(1 if failures else 0)
