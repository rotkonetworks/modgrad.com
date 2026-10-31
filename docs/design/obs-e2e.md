# End-to-end encrypted projects

Status 2026-10-31: design. Nothing built. Depends on the final app origin (§7), which is open.

## 1. What it promises

A project can be **end-to-end encrypted**: its runs (metrics, arrays, events, samples, files) are
encrypted on the client before upload, and only people holding the project's data key can read
them. The server stores ciphertext and the minimum it needs to route, meter and authorize. A
server operator, a database leak or a bucket leak reveals no run contents.

It does not promise:
* hiding **metadata**: project and run names (v1), sizes, timestamps, step counts, who shares with
  whom, when people read;
* **revocation of what was already read** (§5.3);
* protection against a **malicious server serving malicious JavaScript**. The decrypting code is
  served by us; an attacker who controls the origin can ship code that exfiltrates keys. This is
  the standing limit of web E2E (shared with every web E2E product). Mitigations: a reproducible,
  hash-pinned web bundle; the CLI/Python path, which does not run our JS; a future
  extension/desktop viewer. Stated plainly in the UI.

Plain (non-E2E) projects stay as they are; E2E is chosen at project creation.

## 2. Keys

| key | what | where its secret lives |
|---|---|---|
| **data key** `DK` | 32 random bytes per project (per epoch, §5.3) | sealed copies on the server only |
| **account sharing key** `AK` | hybrid X25519 + ML-KEM-768 keypair per account | public half on the server; private half sealed (below) |
| **unlocks** | what opens `AK`'s private half | zafu, passkey PRF, recovery key |

Every account has an `AK` so that anyone can share with anyone, whatever their sign-in method:
* a **zafu** account's `AK` is its site-scoped zid key set (`zidPubkey`: ed25519 identity plus
  `pq_pubkey`); its private half never leaves the wallet; open with `decryptFrom`;
* an **email/passkey** account's `AK` is generated in the browser once (the same suite, via
  `@zafu/pq`, so one sealing format everywhere); its private half is sealed under each unlock:
  * **passkey**: WebAuthn PRF extension (`prf: { eval: { first: salt } }`) gives 32 bytes that only
    the authenticator reproduces; HKDF → AES-256-GCM key wrapping the private half;
  * **recovery key**: 24 words / 32 random bytes shown once; HKDF → wrapping key.

`AK` private material is held in memory for the session only; never in localStorage.

## 3. Data format

* Chunks: the client groups records into chunks (≤ 1 MiB plaintext, or one file), each sealed with
  AES-256-GCM under `DK`, nonce = 96 random bits, associated data =
  `"modgrad-e2e-v1" ‖ project ‖ run ‖ stream (metrics|arrays|events|samples|file:<path>) ‖ chunk index ‖ epoch`.
  The AD binds a chunk to its place: the server cannot swap chunks between runs, streams or
  positions without decryption failing.
* Upload: an encrypted chunk is an opaque record (`{"e2e": 1, "epoch", "i", "ct": base64}`) in the
  run's streams; files are stored as ciphertext. Quotas count ciphertext bytes.
* Server-side selection (`keys`, `stride`, `range`) does not apply: the client fetches chunks and
  filters after decrypting. Live streaming still works chunk by chunk.
* Not supported for E2E in v1: the unmodified W&B SDK (it cannot encrypt). `import modgrad as
  wandb` works (our client encrypts).

## 4. Opening a project

1. The browser fetches the caller's grant for the project: `DK` sealed to the caller's `AK`.
2. It opens `AK` (zafu: `decryptFrom` on the grant directly; passkey: PRF → unwrap `AK` → open
   the grant), keeps `DK` in memory for the session.
3. Chunks are decrypted in a worker and fed to the existing wasm analysis. Nothing new on the server.

The CLI on a training machine (no zafu, no passkey): `modgrad login` opens a browser flow that
unlocks `DK` for the chosen project and hands it to the CLI over a one-time local channel
(loopback redirect with a fresh X25519 key from the CLI: the browser seals `DK` to it). The CLI
keeps it in the OS keyring; `modgrad logout` drops it. A headless box with no browser takes the
recovery key, or a per-machine **device key** (an `AK`-like keypair the owner grants once).

## 5. Sharing

### 5.1 Grant
Alice shares with Bob: her browser fetches Bob's public `AK`, seals `DK` to it
(`encryptFor(..., { requirePq: true })` or the same suite in JS), uploads the grant
`(project, bob, epoch, sealed DK, role read|write)`. The server records the ACL so it will serve Bob
the ciphertext. Write grants let Bob's machines upload under the same `DK`.

### 5.2 Trusting Bob's key
A malicious server could hand Alice its own key as "Bob's". Defences:
* **fingerprint** (safety number) of `AK` shown on both sides; compare out of band;
* **pinning**: Alice's client remembers Bob's `AK` after first use and warns loudly on change
  (key changes are also signed by the old key when the change is voluntary, §6);
* **zafu-native exchange**: when both are zafu users, Bob's keys can come through zafu itself
  (needs a zafu feature: share a contact's site keys), not from our server.

### 5.3 Revoke
Removing Bob deletes his grant and ACL entry (he stops getting ciphertext), and starts a new
**epoch**: a fresh `DK`, sealed to everyone else; new chunks use it. What Bob already read or kept
the old `DK` for stays readable to him unless old chunks are re-encrypted (an explicit, costly
"re-encrypt history" action). Said plainly in the UI.

### 5.4 Teams and links
* a **team key** (an `AK` for the team) sealed to each member; projects grant to the team key, so
  joining a team is one seal and leaving rotates the team key;
* a **public link** carries a random link key in the URL fragment (`#k=…`, never sent to servers);
  the link key seals `DK`; deleting that sealed copy kills the link for anyone who has not opened it.

## 6. Upgrade from email/passkey to zafu

Sign-in already links credentials (signed in + new zafu key → added to the same account). For E2E:
* **Add zafu as an unlock** (one click): open `AK` with the current unlock, seal its private half to
  the user's own zid keys, store as another unlock. `AK` is unchanged: shares and fingerprints are
  untouched, nothing is re-encrypted.
* **Make zafu my identity** (optional, later): `AK` becomes the zid key set; the browser re-seals
  every grant to it (batched approvals), publishes the new public key with a **change notice signed
  by the old `AK`**, then retires the old one. Peers see "Alice's key changed (signed by her
  previous key)" and pinned clients accept it.
* Email/passkey stay as backup unlocks unless removed; removing the last non-zafu unlock without a
  recovery key is refused with an explanation.

## 7. Origin

zid keys are site-scoped and passkeys are bound to their rpId, so **sealed keys are bound to the
app's origin**. Moving the app (modgrad.com/app ↔ app.modgrad.com) after E2E data exists orphans
every zafu- and passkey-sealed key; only recovery keys would still open them. So the origin is fixed
**before** E2E ships. Open decision for the user.

## 8. Server changes

* `accounts`: public `AK` (+ suite, fingerprint, created, signed change history).
* `unlocks(account, kind, sealed private AK)`: passkey/recovery/zafu-wrapped copies.
* `grants(project, recipient account|team|link, epoch, role, sealed DK)`; `projects.e2e`,
  `projects.epoch`.
* Ingest accepts opaque E2E records for E2E projects and refuses plaintext records there (a client
  bug must not silently upload plaintext into an encrypted project).
* Reads of E2E projects: ACL from grants (owner, grant holders), same private/public rules;
  "public" for an E2E project means "listed", contents still need a link key or grant.

## 9. Build order

1. Account `AK` (zafu: zid keys; passkey: PRF-wrapped generated key; recovery key).
2. Single-user E2E projects: create, Python client upload, browser decrypt and view.
3. Grants with fingerprints and pinning; write grants; CLI `modgrad login` key handoff.
4. Upgrade path (§6), teams, public links.
5. Epoch rotation on revoke; re-encrypt history.

Each step gets a review pass (threat model, abuse cases) before the next.
