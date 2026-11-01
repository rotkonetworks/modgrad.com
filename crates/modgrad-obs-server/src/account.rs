//! Account operations on the [`Auth`] store: signing in and linking
//! credentials, browser sessions, the one-time sign-in secrets (email
//! links, `ssh login` links, zafu and passkey challenges), owned projects
//! and the tokens minted for them. The HTTP side is [`crate::portal`].
//!
//! Linking rule, for every kind of credential: signed in and the credential
//! is unknown -> it joins the current account; held by another account ->
//! [`AccountError::CredTaken`] (accounts are never merged silently);
//! signed out and unknown -> a new account. Two exceptions, both decided by
//! proof of possession:
//!
//! * an **auto** account (made by an SSH key's first connect, never signed
//!   in on the web) whose only credential is the one presented is folded
//!   into the current account, projects included. Whoever proves that key
//!   already controls everything in it.
//! * an SSH key added on the web is unconfirmed (anyone can paste a public
//!   key). Proving the key (`ssh <server> login`) confirms it in the
//!   account that added it, or, from anyone else, drops that claim.
//!
//! Every secret is stored as its SHA-256 ([`hash`]); lookups compare
//! digests. Sessions slide: each use pushes `expires` out, up to
//! [`PortalConfig::session_max_days`] after the family's first sign-in, and
//! `last_seen` reaches the disk at most every [`PortalConfig::seen_every`] seconds.

use crate::auth::{ANON_PREFIX, Account, Auth, Challenge, Cred, CredKind, Credential, EmailTok, Owned, ProjectTok, Session, SshTok, Visibility, hash, hash_bytes, new_account_id, random_b64url, random_bytes};
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum AccountError {
    #[error("this credential belongs to another account; sign in with it and remove it there first")]
    CredTaken,
    #[error("this is the account's only credential; add another before removing it")]
    LastCred,
    #[error("that project name is taken")]
    NameTaken,
    #[error("{0}")]
    BadName(String),
    #[error("{0}")]
    AlreadyOwned(String),
    #[error("{0} not found")]
    NotFound(&'static str),
    #[error("{0}")]
    Forbidden(String),
    /// A one-time secret that is unknown, used or expired.
    #[error("this sign-in link or challenge is invalid, used or expired")]
    BadToken,
    #[error("too many sign-in attempts in flight; retry shortly")]
    Busy,
    #[error("{0}")]
    RateLimited(String),
    /// The session has not proven a credential recently enough for this.
    #[error("confirm it is you: sign in again with one of this account's sign-in methods, then retry within 10 minutes")]
    Reauth,
    #[error("auth store: {0}")]
    Store(String),
}

impl AccountError {
    /// The stable `code` of the JSON error.
    pub fn code(&self) -> &'static str {
        match self {
            AccountError::CredTaken => "cred_taken",
            AccountError::LastCred => "last_cred",
            AccountError::NameTaken => "name_taken",
            AccountError::BadName(_) => "bad_name",
            AccountError::AlreadyOwned(_) => "already_owned",
            AccountError::NotFound(_) => "not_found",
            AccountError::Forbidden(_) => "forbidden",
            AccountError::BadToken => "bad_token",
            AccountError::Busy => "busy",
            AccountError::RateLimited(_) => "rate_limited",
            AccountError::Reauth => "reauth",
            AccountError::Store(_) => "store",
        }
    }
    pub fn status(&self) -> u16 {
        match self {
            AccountError::CredTaken | AccountError::LastCred | AccountError::NameTaken | AccountError::AlreadyOwned(_) => 409,
            AccountError::BadName(_) => 400,
            AccountError::NotFound(_) => 404,
            AccountError::Forbidden(_) | AccountError::Reauth => 403,
            AccountError::BadToken => 401,
            AccountError::Busy => 503,
            AccountError::RateLimited(_) => 429,
            AccountError::Store(_) => 500,
        }
    }
}

fn store(e: std::io::Error) -> AccountError {
    AccountError::Store(e.to_string())
}

/// The outcome of presenting a credential.
#[derive(Debug, Clone, PartialEq)]
pub struct SignIn {
    pub account: String,
    /// The credential joined an account that was already signed in.
    pub linked: bool,
    /// A new account was made for it.
    pub created: bool,
}

/// Who is reading: the session's account and the bearer token, if any.
#[derive(Debug, Clone, PartialEq)]
pub struct Viewer {
    pub account: Option<String>,
    pub cred: Cred,
}

impl Viewer {
    pub fn nobody() -> Viewer {
        Viewer { account: None, cred: Cred::None }
    }
}

/// May a viewer read a project?
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Unowned or public: anyone.
    Open,
    /// Private, and the viewer is the owner or holds a token for it.
    Allowed,
    /// Private, and the viewer brought no session and no token.
    SignedOut,
    /// Private, and what the viewer brought does not cover it.
    Denied,
}

impl Access {
    pub fn ok(self) -> bool {
        matches!(self, Access::Open | Access::Allowed)
    }
}

/// Names that would shadow a route or read as official.
pub const RESERVED: &[&str] = &["api", "login", "account", "claim", "admin", "lab", "docs", "new", "me", "static", "assets"];

/// `^[a-z0-9][a-z0-9-]{2,39}$`, not reserved, not `anon-…`.
pub fn check_project_name(name: &str) -> Result<(), AccountError> {
    let b = name.as_bytes();
    let shape = (3..=40).contains(&b.len()) && b[0].is_ascii_alphanumeric() && !b[0].is_ascii_uppercase() && b.iter().all(|c| c.is_ascii_digit() || c.is_ascii_lowercase() || *c == b'-');
    if !shape {
        return Err(AccountError::BadName(format!("{name:?}: a project name is 3-40 characters of a-z, 0-9 and '-', starting with a letter or digit")));
    }
    if name.starts_with(ANON_PREFIX) || RESERVED.contains(&name) {
        return Err(AccountError::BadName(format!("{name:?} is reserved")));
    }
    Ok(())
}

/// Lowercased, trimmed address, if it looks like one. Strict on purpose:
/// it goes into a mail header.
pub fn normalize_email(s: &str) -> Option<String> {
    let a = s.trim().to_ascii_lowercase();
    let (local, domain) = a.split_once('@')?;
    let ok = (3..=254).contains(&a.len())
        && !local.is_empty()
        && local.len() <= 64
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && a.chars().all(|c| c.is_ascii_alphanumeric() || "@.!#$%&'*+/=?^_`{|}~-".contains(c))
        && a.matches('@').count() == 1;
    ok.then_some(a)
}

/// `anon-` plus the random suffix the server mints (or a chosen label): a name an anonymous
/// project can have, nothing else.
pub fn check_project_name_anon(name: &str) -> bool {
    name.len() <= 64 && name.starts_with(ANON_PREFIX) && name.bytes().all(|c| c.is_ascii_digit() || c.is_ascii_lowercase() || c == b'-')
}

/// The project of a run id (its first segment).
pub fn project_of(run: &str) -> &str {
    run.split('/').next().unwrap_or(run)
}

/// `ses_` / `tok_` + 16 hex of a stored hash: a public handle on a secret.
fn handle(prefix: &str, h: &str) -> String {
    format!("{prefix}_{}", &h[..16])
}

/// `secs` from now on the monotonic clock, for the secrets kept in memory only (challenges, a pending
/// identity's act window, its tickets): a step of the host's wall clock neither reopens nor ends them
/// (review r27, R27-02). See [`span`] for odd values.
pub fn deadline(secs: f64) -> std::time::Instant {
    let now = std::time::Instant::now();
    now.checked_add(span(secs)).unwrap_or_else(|| now + std::time::Duration::from_secs(100 * 365 * 86400))
}

/// `secs` as a span of the monotonic clock: negative or NaN is none (already over), one too long
/// for a `Duration` is the longest.
pub fn span(secs: f64) -> std::time::Duration {
    // `f64::max` takes 0.0 over NaN
    std::time::Duration::try_from_secs_f64(secs.max(0.0)).unwrap_or(std::time::Duration::MAX)
}

impl Auth {
    fn now() -> f64 {
        modgrad_obs::now_unix()
    }

    // ------------------------------------------------------------ sign-in

    /// Present a proven credential (the caller verified it), signed in as
    /// `current` or not. See the module docs for the linking rule.
    pub fn sign_in(&self, current: Option<&str>, kind: CredKind) -> Result<SignIn, AccountError> {
        self.sign_in_gated(current, kind, || true, || true)
    }

    /// [`Auth::sign_in`], asking `may_create` before making a new account
    /// (the web's account-creation limits: review r6) and `may_link` before
    /// adding a credential to `current` (a recent sign-in: review r7).
    pub fn sign_in_gated(&self, current: Option<&str>, kind: CredKind, may_create: impl FnOnce() -> bool, may_link: impl Fn() -> bool) -> Result<SignIn, AccountError> {
        let now = Self::now();
        let key = kind.key();
        let mut db = self.db.write().unwrap();
        if let Some(cur) = current
            && !db.accounts.contains_key(cur)
        {
            return Err(AccountError::NotFound("account"));
        }
        let mut holder = db.holder(&key).map(|(a, c)| (a.id.clone(), a.auto, a.creds.len(), c.kind.clone()));
        // a passkey proven against a key read before this lock must still be the stored one: removed
        // and registered again (by anyone) in between, it is not the credential that was verified
        if let (Some((_, _, _, CredKind::Passkey { public_key: stored, .. })), CredKind::Passkey { public_key: proven, .. }) = (&holder, &kind)
            && stored != proven
        {
            return Err(AccountError::CredTaken);
        }
        // a web-added SSH key that is now proven
        if let Some((hid, _, _, CredKind::Ssh { verified: false, .. })) = &holder {
            let hid = hid.clone();
            if current == Some(hid.as_str()) {
                if !may_link() {
                    return Err(AccountError::Reauth);
                }
                let acct = db.accounts.get_mut(&hid).unwrap();
                for c in acct.creds.iter_mut().filter(|c| c.kind.key() == key) {
                    c.kind = kind.clone();
                    c.last_used = Some(now);
                }
                own_key_project(&mut db, &kind, &hid);
                self.persist(&mut db).map_err(store)?;
                return Ok(SignIn { account: hid, linked: true, created: false });
            }
            db.accounts.get_mut(&hid).unwrap().creds.retain(|c| c.kind.key() != key);
            holder = None;
        }
        let out = match (holder, current) {
            (Some((hid, ..)), None) => {
                touch(db.accounts.get_mut(&hid).unwrap(), &kind, now);
                SignIn { account: hid, linked: false, created: false }
            }
            (Some((hid, ..)), Some(cur)) if cur == hid => {
                touch(db.accounts.get_mut(&hid).unwrap(), &kind, now);
                SignIn { account: hid, linked: false, created: false }
            }
            (Some((_, true, 1, _)), Some(_)) if !may_link() => return Err(AccountError::Reauth),
            (Some((hid, true, 1, _)), Some(cur)) => {
                // fold the key's auto account into this one
                let gone = db.accounts.remove(&hid).unwrap();
                let acct = db.accounts.get_mut(cur).unwrap();
                for mut c in gone.creds {
                    c.last_used = Some(now);
                    acct.creds.push(c);
                }
                for o in db.owned.values_mut().filter(|o| o.owner == hid) {
                    o.owner = cur.to_string();
                }
                db.sessions.retain(|_, s| s.account != hid);
                SignIn { account: cur.to_string(), linked: true, created: false }
            }
            (Some(_), Some(_)) => return Err(AccountError::CredTaken),
            (None, Some(_)) if !may_link() => return Err(AccountError::Reauth),
            (None, Some(cur)) => {
                db.accounts.get_mut(cur).unwrap().creds.push(Credential { kind: kind.clone(), added: now, last_used: Some(now) });
                SignIn { account: cur.to_string(), linked: true, created: false }
            }
            (None, None) => {
                if !may_create() {
                    return Err(AccountError::RateLimited("too many new accounts; try again later".into()));
                }
                let id = new_account_id().map_err(store)?;
                db.accounts.insert(id.clone(), Account { id: id.clone(), created: now, creds: vec![Credential { kind: kind.clone(), added: now, last_used: Some(now) }], auto: false, handle: None, notices: Vec::new() });
                SignIn { account: id, linked: false, created: true }
            }
        };
        own_key_project(&mut db, &kind, &out.account);
        self.persist(&mut db).map_err(store)?;
        Ok(out)
    }

    /// Add an SSH key to an account from its public key alone (no proof):
    /// stored unconfirmed until `ssh <server> login` from that key.
    pub fn add_ssh_key(&self, account: &str, fingerprint: &str, public_key: &str, label: Option<String>) -> Result<String, AccountError> {
        let kind = CredKind::Ssh { fingerprint: fingerprint.into(), public_key: Some(public_key.into()), label, verified: false };
        let id = kind.id();
        let mut db = self.db.write().unwrap();
        match db.holder(&kind.key()) {
            Some((a, _)) if a.id == account => return Ok(id),
            Some(_) => return Err(AccountError::CredTaken),
            None => {}
        }
        let acct = db.accounts.get_mut(account).ok_or(AccountError::NotFound("account"))?;
        // keys waiting to be proven, per account: a bound on pasting other people's keys
        if acct.creds.iter().filter(|c| matches!(c.kind, CredKind::Ssh { verified: false, .. })).count() >= 10 {
            return Err(AccountError::Forbidden("at most 10 SSH keys may wait to be proven; prove or remove some first".into()));
        }
        acct.creds.push(Credential { kind, added: Self::now(), last_used: None });
        self.persist(&mut db).map_err(store)?;
        Ok(id)
    }

    /// Revoke every token that writes to `project` (project, claim and run
    /// tokens), leaving ownership alone: the first step of deleting it, so no
    /// running job can write back what is being deleted (review r5).
    pub fn revoke_project_writers(&self, project: &str) -> Result<(), AccountError> {
        let mut db = self.db.write().unwrap();
        db.projects.retain(|_, p| p.project != project);
        db.claims.retain(|_, p| p != project);
        // SSH keys too: an open connection checks its route before each write
        db.ssh_keys.retain(|_, p| p != project);
        let gone: Vec<String> = db.runs.keys().filter(|r| project_of(r) == project).cloned().collect();
        for r in gone {
            if let Some(Some(h)) = db.runs.remove(&r) {
                db.run_tokens.remove(&h);
            }
        }
        self.persist(&mut db).map_err(store)?;
        crate::files::bump_epoch(project);
        Ok(())
    }

    /// Is a credential with this key (its id) on any account?
    pub fn cred_registered(&self, kind: &CredKind) -> bool {
        self.db.read().unwrap().holder(&kind.key()).is_some()
    }

    /// [`Auth::readable`] for one run: a run token also reads its own run.
    pub fn readable_run(&self, run: &str, v: &Viewer) -> Access {
        if matches!(&v.cred, Cred::Run(r) if r == run) {
            return Access::Allowed;
        }
        self.readable(project_of(run), v)
    }

    /// Does `account` hold the SSH key `fingerprint` as added on the web and not yet proven?
    pub fn has_unconfirmed_ssh(&self, account: &str, fingerprint: &str) -> bool {
        self.db.read().unwrap().accounts.get(account).is_some_and(|a| a.creds.iter().any(|c| matches!(&c.kind, CredKind::Ssh { fingerprint: f, verified: false, .. } if f == fingerprint)))
    }

    pub fn account(&self, id: &str) -> Option<Account> {
        self.db.read().unwrap().accounts.get(id).cloned()
    }

    /// The account and stored key of a passkey: (account, COSE key b64url, alg, sign count).
    pub fn passkey(&self, cred_id: &str) -> Option<(String, String, i64, u32)> {
        let db = self.db.read().unwrap();
        match db.holder(&format!("passkey:{cred_id}")) {
            Some((a, Credential { kind: CredKind::Passkey { public_key, alg, sign_count, .. }, .. })) => Some((a.id.clone(), public_key.clone(), *alg, *sign_count)),
            _ => None,
        }
    }

    /// Remove one credential (by [`CredKind::id`]); never the last.
    pub fn remove_cred(&self, account: &str, id: &str) -> Result<Credential, AccountError> {
        let mut db = self.db.write().unwrap();
        let acct = db.accounts.get_mut(account).ok_or(AccountError::NotFound("account"))?;
        let i = acct.creds.iter().position(|c| c.kind.id() == id).ok_or(AccountError::NotFound("credential"))?;
        // the last credential that can sign in (an SSH key pasted and not proven cannot, and may
        // disappear: review r6) is never removed
        let usable = |c: &Credential| !matches!(c.kind, CredKind::Ssh { verified: false, .. });
        if usable(&acct.creds[i]) && acct.creds.iter().filter(|c| usable(c)).count() == 1 {
            return Err(AccountError::LastCred);
        }
        let c = acct.creds.remove(i);
        let removed = c.clone();
        // whoever signed in with it is signed out (a stolen credential, removed, takes its sessions)
        let k = c.kind.key();
        // sessions with no recorded credential (older than review r6) are ended too: they may be its
        db.sessions.retain(|_, s| !(s.account == account && (s.cred.is_none() || s.cred.as_deref() == Some(k.as_str()) || s.proven_cred.as_deref() == Some(k.as_str()))));
        let mut revoked = Vec::new();
        db.projects.retain(|_, p| {
            let keep = p.cred.as_deref() != Some(k.as_str());
            if !keep {
                revoked.push(p.project.clone());
            }
            keep
        });
        for p in revoked {
            crate::files::bump_epoch(&p);
        }
        // the key no longer routes to the account's project
        if let CredKind::Ssh { fingerprint, .. } = &c.kind {
            db.ssh_keys.remove(fingerprint);
        }
        self.persist(&mut db).map_err(store)?;
        Ok(removed)
    }

    // ------------------------------------------------------------ sessions

    /// A new browser session; returns the cookie value (32 random bytes,
    /// b64url), which is stored only as its hash.
    pub fn new_session(&self, account: &str, ua: &str) -> Result<String, AccountError> {
        self.new_session_with(account, ua, None)
    }

    /// A session opened by the credential `cred` (its [`CredKind::key`]):
    /// removing that credential ends it.
    pub fn new_session_with(&self, account: &str, ua: &str, cred: Option<&CredKind>) -> Result<String, AccountError> {
        let cookie = random_b64url(32).map_err(store)?;
        let now = Self::now();
        let mut db = self.db.write().unwrap();
        let acct = db.accounts.get_mut(account).ok_or(AccountError::NotFound("account"))?;
        acct.auto = false;
        let ua: String = ua.chars().filter(|c| !c.is_control()).take(200).collect();
        let family = random_b64url(16).map_err(store)?;
        db.sessions.insert(hash(&cookie), Session { account: account.into(), created: now, last_seen: now, expires: self.expiry(now, now), ua, cred: cred.map(CredKind::key), proven: None, proven_cred: None, family, issued: now, written: now });
        self.persist(&mut db).map_err(store)?;
        Ok(cookie)
    }

    /// When a session seen at `now` expires: [`PortalConfig::session_days`] after `now`, but never
    /// later than [`PortalConfig::session_max_days`] after its family began at `created` (review r23,
    /// R23-03).
    fn expiry(&self, created: f64, now: f64) -> f64 {
        (now + self.portal.session_days * 86400.0).min(created + self.portal.session_max_days * 86400.0)
    }

    /// Is the session live at `now`: not expired, and its family within its absolute lifetime (a
    /// session stored before review r23 may carry a later `expires`).
    fn live(&self, s: &Session, now: f64) -> bool {
        s.expires > now && now < s.created + self.portal.session_max_days * 86400.0
    }

    /// The account of a live session cookie; slides its expiry (up to the family's absolute end).
    pub fn session(&self, cookie: &str) -> Option<String> {
        let h = hash(cookie);
        let now = Self::now();
        {
            let db = self.db.read().unwrap();
            let s = db.sessions.get(&h)?;
            if !self.live(s, now) || !db.accounts.contains_key(&s.account) {
                return None;
            }
            if now - s.written < self.portal.seen_every {
                return Some(s.account.clone());
            }
        }
        let mut db = self.db.write().unwrap();
        let s = db.sessions.get_mut(&h)?;
        let expires = self.expiry(s.created, now);
        s.last_seen = now;
        s.expires = expires;
        s.written = now;
        let account = s.account.clone();
        if let Err(e) = self.persist(&mut db) {
            tracing::warn!("auth store: {e}");
        }
        Some(account)
    }

    /// The session behind a cookie: (account, its credential key, whether a
    /// credential was proven in it within [`REAUTH_SECS`]). Does not slide it.
    pub fn session_state(&self, cookie: &str) -> Option<(String, Option<String>, bool)> {
        let now = Self::now();
        let db = self.db.read().unwrap();
        let s = db.sessions.get(&hash(cookie)).filter(|s| self.live(s, now))?;
        // the credential last proven in it (else the one that opened it)
        Some((s.account.clone(), s.proven_cred.clone().or_else(|| s.cred.clone()), now - s.proven.unwrap_or(s.created) < REAUTH_SECS))
    }

    /// Seconds the session behind a cookie stays fresh (a credential proven in it within
    /// [`REAUTH_SECS`]); 0 when stale or unknown. The account page shows "Confirm it's you" only then.
    pub fn fresh_for(&self, cookie: &str) -> f64 {
        let now = Self::now();
        let db = self.db.read().unwrap();
        db.sessions.get(&hash(cookie)).filter(|s| self.live(s, now)).map_or(0.0, |s| (REAUTH_SECS - (now - s.proven.unwrap_or(s.created))).max(0.0))
    }

    /// A credential of the session's own account was just proven in it: the session gets a new
    /// cookie, fresh, and the old cookie ends (review r21, R21-01). A copy of the old cookie (stolen,
    /// stale) therefore never becomes fresh, whatever made its owner prove a credential again. Same
    /// account, opening credential, start time and family (review r22, R22-03/06); not a sign-out,
    /// so no project epoch moves (signed URLs the owner minted stay). The old cookie is kept as
    /// retired for [`RETIRED_SECS`], only so that a sign-out already in flight with it still ends the
    /// family. None if the old cookie names no live session. If the store cannot be written, the
    /// rotation stands in memory and the new cookie is returned: the browser holds a valid cookie
    /// and stays signed in (R22-06; on a restart before the next write the old cookie is back, stale).
    pub fn rotate_session(&self, cookie: &str, ua: &str, cred: &CredKind) -> Result<Option<String>, AccountError> {
        let new = random_b64url(32).map_err(store)?;
        let fresh_family = random_b64url(16).map_err(store)?;
        let now = Self::now();
        let mut db = self.db.write().unwrap();
        let old_hash = hash(cookie);
        let Some(mut old) = db.sessions.get(&old_hash).filter(|s| self.live(s, now)).cloned() else { return Ok(None) };
        db.sessions.remove(&old_hash);
        if old.family.is_empty() {
            old.family = fresh_family;
        }
        let ua: String = ua.chars().filter(|c| !c.is_control()).take(200).collect();
        // bounded: past [`MAX_RETIRED`], the oldest is forgotten (it could only have signed its
        // family out; review r23, R23-06)
        if db.retired.len() >= MAX_RETIRED {
            db.retired.retain(|_, r| r.expires > now);
        }
        while db.retired.len() >= MAX_RETIRED {
            let Some(oldest) = db.retired.iter().min_by(|a, b| a.1.expires.total_cmp(&b.1.expires)).map(|(k, _)| k.clone()) else { break };
            db.retired.remove(&oldest);
        }
        db.retired.insert(old_hash, crate::auth::Retired { account: old.account.clone(), family: old.family.clone(), expires: now + RETIRED_SECS });
        let expires = self.expiry(old.created, now);
        db.sessions.insert(hash(&new), Session { last_seen: now, expires, ua, proven: Some(now), proven_cred: Some(cred.key()), issued: now, written: now, ..old });
        if let Err(e) = self.persist(&mut db) {
            tracing::warn!("auth store (session rotation kept in memory): {e}");
        }
        Ok(Some(new))
    }

    /// Should the response send this cookie to the browser again, and with which `Max-Age`
    /// (seconds)? Only the family's live cookie (a retired or unknown one never: it would put a dead
    /// cookie back over a newer one, review r22, R22-03), at most once per
    /// [`PortalConfig::cookie_refresh`]; the age runs to the session's expiry, so never past the
    /// family's absolute end (review r23, R23-03). The check and the mark are one write: of two
    /// concurrent reads, one refreshes.
    pub fn refresh_cookie(&self, cookie: &str) -> Option<u64> {
        let now = Self::now();
        let mut db = self.db.write().unwrap();
        let max = self.portal.session_max_days * 86400.0;
        let s = db.sessions.get_mut(&hash(cookie))?;
        if s.expires <= now || now >= s.created + max || now - s.issued < self.portal.cookie_refresh {
            return None;
        }
        s.issued = now;
        Some((s.expires.min(s.created + max) - now).max(0.0) as u64)
    }

    /// End every session of a family (one cookie at a time is live in it; a session stored before
    /// review r22 has no family and ends alone) and forget its retired cookies.
    fn end_family(db: &mut crate::auth::Db, account: &str, family: &str, only: &str) {
        db.sessions.retain(|h, s| !(s.account == account && if s.family.is_empty() { h == only } else { s.family == family }));
        if !family.is_empty() {
            db.retired.retain(|_, r| r.family != family);
        }
    }

    /// Signed raw URLs a session minted for the account's projects outlive it by up to their
    /// TTL unless the projects' epoch moves (review r14: a stolen session's URLs lived an hour
    /// after the owner ended it). Ending a session is when the owner says "that was not me".
    fn bump_account_epochs(db: &crate::auth::Db, account: &str) {
        for (name, o) in &db.owned {
            if o.owner == account {
                crate::files::bump_epoch(name);
            }
        }
    }

    /// Sign out the session behind a cookie, with its family: the cookie may have been rotated
    /// a moment ago (a sign-out in flight; the cookie is then retired, [`RETIRED_SECS`]), and the
    /// session it became ends too (review r22, R22-03). With the live cookie, the account's
    /// projects' epoch moves (every signed URL for them dies, review r14-07); with a retired one it
    /// does not: a stolen copy of a cookie rotated a moment ago signs that family out, and does not
    /// void the URLs the owner minted on other devices (review r23, R23-06).
    pub fn end_session(&self, cookie: &str) -> Result<(), AccountError> {
        let now = Self::now();
        let mut db = self.db.write().unwrap();
        let h = hash(cookie);
        let found = match db.sessions.get(&h) {
            Some(s) => Some((s.account.clone(), s.family.clone(), true)),
            None => db.retired.get(&h).filter(|r| r.expires > now).map(|r| (r.account.clone(), r.family.clone(), false)),
        };
        db.retired.remove(&h);
        if let Some((account, family, live)) = found {
            Self::end_family(&mut db, &account, &family, &h);
            if live {
                Self::bump_account_epochs(&db, &account);
            }
            self.persist(&mut db).map_err(store)?;
        }
        Ok(())
    }

    /// Sign out one of an account's sessions by its `ses_…` id.
    pub fn end_session_id(&self, account: &str, id: &str) -> Result<(), AccountError> {
        let mut db = self.db.write().unwrap();
        let (h, family) = db.sessions.iter().find(|(h, s)| s.account == account && handle("ses", h) == id).map(|(h, s)| (h.clone(), s.family.clone())).ok_or(AccountError::NotFound("session"))?;
        Self::end_family(&mut db, account, &family, &h);
        Self::bump_account_epochs(&db, account);
        self.persist(&mut db).map_err(store)?;
        Ok(())
    }

    /// `[{id, created, last_seen, ua, current}]`.
    pub fn sessions_json(&self, account: &str, current_cookie: Option<&str>) -> Vec<Value> {
        let cur = current_cookie.map(hash);
        let db = self.db.read().unwrap();
        db.sessions
            .iter()
            .filter(|(_, s)| s.account == account)
            .map(|(h, s)| json!({ "id": handle("ses", h), "created": s.created, "last_seen": s.last_seen, "ua": s.ua, "current": cur.as_deref() == Some(h.as_str()) }))
            .collect()
    }

    // ------------------------------------------------------- one-time secrets

    /// An email sign-in token for `address` (already normalised).
    pub fn email_token(&self, address: &str, requested_by: Option<&str>) -> Result<String, AccountError> {
        let t = random_b64url(32).map_err(store)?;
        let mut db = self.db.write().unwrap();
        db.email_tokens.insert(hash(&t), EmailTok { address: address.into(), expires: Self::now() + self.portal.email_ttl, requested_by: requested_by.map(String::from) });
        self.persist(&mut db).map_err(store)?;
        Ok(t)
    }

    /// Who asked for an email token (None: a signed-out request), without
    /// using it up; unknown or expired tokens are `BadToken`.
    pub fn email_token_requester(&self, token: &str) -> Result<Option<String>, AccountError> {
        let db = self.db.read().unwrap();
        let t = db.email_tokens.get(&hash(token)).ok_or(AccountError::BadToken)?;
        if t.expires <= Self::now() {
            return Err(AccountError::BadToken);
        }
        Ok(t.requested_by.clone())
    }

    /// The address of an email token, without using it up.
    pub fn email_token_address(&self, token: &str) -> Result<String, AccountError> {
        let db = self.db.read().unwrap();
        let t = db.email_tokens.get(&hash(token)).ok_or(AccountError::BadToken)?;
        if t.expires <= Self::now() {
            return Err(AccountError::BadToken);
        }
        Ok(t.address.clone())
    }

    /// The key fingerprint of an `ssh login` token, without using it up.
    pub fn ssh_token_fingerprint(&self, token: &str) -> Result<String, AccountError> {
        let db = self.db.read().unwrap();
        let t = db.ssh_tokens.get(&hash(token)).ok_or(AccountError::BadToken)?;
        if t.expires <= Self::now() {
            return Err(AccountError::BadToken);
        }
        Ok(t.fingerprint.clone())
    }

    /// The address of an email token, once.
    pub fn consume_email(&self, token: &str) -> Result<String, AccountError> {
        let mut db = self.db.write().unwrap();
        let t = db.email_tokens.remove(&hash(token)).ok_or(AccountError::BadToken)?;
        self.persist(&mut db).map_err(store)?;
        if t.expires <= Self::now() {
            return Err(AccountError::BadToken);
        }
        Ok(t.address)
    }

    /// An `ssh login` token, bound to the key that asked for it.
    pub fn ssh_login_token(&self, fingerprint: &str, public_key: &str) -> Result<String, AccountError> {
        let t = random_b64url(32).map_err(store)?;
        let mut db = self.db.write().unwrap();
        db.ssh_tokens.insert(hash(&t), SshTok { fingerprint: fingerprint.into(), public_key: public_key.into(), expires: Self::now() + self.portal.ssh_ttl });
        self.persist(&mut db).map_err(store)?;
        Ok(t)
    }

    /// The key behind an `ssh login` token, once: (fingerprint, openssh line).
    pub fn consume_ssh_login(&self, token: &str) -> Result<(String, String), AccountError> {
        let mut db = self.db.write().unwrap();
        let t = db.ssh_tokens.remove(&hash(token)).ok_or(AccountError::BadToken)?;
        self.persist(&mut db).map_err(store)?;
        if t.expires <= Self::now() {
            return Err(AccountError::BadToken);
        }
        Ok((t.fingerprint, t.public_key))
    }

    /// `n` fresh random bytes for a challenge.
    pub fn challenge_bytes(n: usize) -> Result<Vec<u8>, AccountError> {
        random_bytes(n).map_err(store)
    }

    /// Remember a challenge (by hash, in memory) until it is used or
    /// expires; returns when it expires (unix seconds, for display).
    pub fn put_challenge(&self, bytes: &[u8], c: Challenge) -> Result<f64, AccountError> {
        self.put_challenge_for(bytes, c, self.portal.challenge_ttl)
    }

    /// [`Auth::put_challenge`] with its own lifetime (the external-identity flow lives 10 minutes).
    /// The table is memory only, so its expiry is on the monotonic clock ([`deadline`]).
    pub fn put_challenge_for(&self, bytes: &[u8], c: Challenge, ttl: f64) -> Result<f64, AccountError> {
        let now = std::time::Instant::now();
        let expires = deadline(ttl);
        let mut db = self.db.write().unwrap();
        if db.challenges.len() >= self.portal.max_challenges {
            db.challenges.retain(|_, (_, e)| *e > now);
            if db.challenges.len() >= self.portal.max_challenges {
                return Err(AccountError::Busy);
            }
        }
        db.challenges.insert(hash_bytes(bytes), (c, expires));
        Ok(Self::now() + ttl)
    }

    /// A challenge's content without using it up (None if unknown or expired).
    pub fn peek_challenge(&self, bytes: &[u8]) -> Option<Challenge> {
        let db = self.db.read().unwrap();
        let (c, e) = db.challenges.get(&hash_bytes(bytes))?;
        (*e > std::time::Instant::now()).then(|| c.clone())
    }

    /// Change a live challenge in place, under one write lock: `f` sees it and answers; None if it
    /// is unknown or expired. No other request ever finds it missing meanwhile, so a sign-in that
    /// ends it cannot miss it while it is being changed (it replaces a take-and-put-back: review r24,
    /// R24-02).
    pub fn update_challenge<R>(&self, bytes: &[u8], f: impl FnOnce(&mut Challenge) -> R) -> Option<R> {
        let now = std::time::Instant::now();
        let mut db = self.db.write().unwrap();
        let (c, e) = db.challenges.get_mut(&hash_bytes(bytes))?;
        (*e > now).then(|| f(c))
    }

    /// The account that holds the credential with this key, if any (matching is by key only:
    /// for an external identity `(issuer, subject)`, never an address).
    pub fn holder_of(&self, kind: &CredKind) -> Option<String> {
        self.db.read().unwrap().holder(&kind.key()).map(|(a, _)| a.id.clone())
    }

    /// Record a change to an account's sign-in methods in its notice list (kept: the last 50).
    pub fn add_notice(&self, account: &str, text: String) -> Result<(), AccountError> {
        let mut db = self.db.write().unwrap();
        let Some(a) = db.accounts.get_mut(account) else { return Ok(()) };
        a.notices.push(crate::auth::Notice { at: Self::now(), text });
        let over = a.notices.len().saturating_sub(crate::auth::MAX_NOTICES);
        a.notices.drain(..over);
        self.persist(&mut db).map_err(store)
    }

    /// Take a challenge back, once; None if unknown, used or expired.
    pub fn take_challenge(&self, bytes: &[u8]) -> Option<Challenge> {
        let (c, e) = self.db.write().unwrap().challenges.remove(&hash_bytes(bytes))?;
        (e > std::time::Instant::now()).then_some(c)
    }

    // ------------------------------------------------------------ projects

    /// Can `v` read project `project`?
    pub fn readable(&self, project: &str, v: &Viewer) -> Access {
        let db = self.db.read().unwrap();
        let Some(o) = db.owned.get(project) else { return Access::Open };
        if o.visibility == Visibility::Public {
            return Access::Open;
        }
        // a run token writes its run only; it reads nothing of a private project but that run
        // ([`Auth::readable_run`]), so it never covers the project as a whole
        let token_covers = match &v.cred {
            Cred::Project(p) => p == project,
            Cred::Run(_) | Cred::None => false,
        };
        if token_covers || v.account.as_deref() == Some(o.owner.as_str()) {
            Access::Allowed
        } else if v.account.is_none() && v.cred == Cred::None {
            Access::SignedOut
        } else {
            Access::Denied
        }
    }

    pub fn owned(&self, project: &str) -> Option<Owned> {
        self.db.read().unwrap().owned.get(project).cloned()
    }

    /// The account's projects, by name.
    pub fn projects_of(&self, account: &str) -> Vec<(String, Owned)> {
        self.db.read().unwrap().owned.iter().filter(|(_, o)| o.owner == account).map(|(n, o)| (n.clone(), o.clone())).collect()
    }

    /// Does the token store know `name` as a project (owned, tokens, SSH
    /// keys, claims, runs)? The run store and boards are checked by the caller.
    pub fn name_known(&self, name: &str) -> bool {
        let db = self.db.read().unwrap();
        let prefix = format!("{name}/");
        db.owned.contains_key(name)
            || db.projects.values().any(|p| p.project == name)
            || db.ssh_keys.values().any(|p| p == name)
            || db.claims.values().any(|p| p == name)
            || db.runs.keys().any(|r| r.starts_with(&prefix))
    }

    /// A new owned project. `in_use` = the caller found runs or boards under the name.
    pub fn create_project(&self, account: &str, name: &str, visibility: Visibility, in_use: bool) -> Result<(), AccountError> {
        check_project_name(name)?;
        if in_use || self.name_known(name) {
            return Err(AccountError::NameTaken);
        }
        let mut db = self.db.write().unwrap();
        if !db.accounts.contains_key(account) {
            return Err(AccountError::NotFound("account"));
        }
        if db.owned.contains_key(name) {
            return Err(AccountError::NameTaken);
        }
        // a cheap bound on what one account can spread over (each project is listed, indexed and
        // walked by quotas and retention)
        if db.owned.values().filter(|o| o.owner == account).count() >= MAX_PROJECTS_PER_ACCOUNT {
            return Err(AccountError::Forbidden(format!("an account holds at most {MAX_PROJECTS_PER_ACCOUNT} projects")));
        }
        db.owned.insert(name.into(), Owned { owner: account.into(), visibility, created: Self::now(), description: None });
        self.persist(&mut db).map_err(store)
    }

    pub fn set_visibility(&self, account: &str, name: &str, visibility: Visibility) -> Result<(), AccountError> {
        let mut db = self.db.write().unwrap();
        match db.owned.get_mut(name) {
            Some(o) if o.owner == account => o.visibility = visibility,
            _ => return Err(AccountError::NotFound("project")),
        }
        self.persist(&mut db).map_err(store)?;
        // only once the owner's change stands (review r4b: anyone could void any project's URLs)
        crate::files::bump_epoch(name);
        Ok(())
    }

    /// Set (or clear, with None or an empty text) the description of one of the account's projects.
    /// The text is checked by [`valid_description`]; what is stored is what it returns.
    pub fn set_description(&self, account: &str, name: &str, text: Option<&str>) -> Result<Option<String>, AccountError> {
        let d = match text {
            Some(t) => valid_description(t).map_err(AccountError::BadName)?,
            None => None,
        };
        let mut db = self.db.write().unwrap();
        match db.owned.get_mut(name) {
            Some(o) if o.owner == account => o.description = d.clone(),
            _ => return Err(AccountError::NotFound("project")),
        }
        self.persist(&mut db).map_err(store)?;
        Ok(d)
    }

    /// What Explore may list, under one read of the store: owned projects that are public and whose
    /// owner account exists and has signed in on the web (not an SSH key's automatic account). A
    /// claimed `anon-…` project counts once its owner made it public (claiming makes it private); an
    /// unclaimed one is not owned and never listed. An SSH key's project is never listed, whoever
    /// holds the key now: it starts public without anyone choosing that. Each as (name, owner's
    /// handle, description); never the owner's account id.
    pub fn explore_projects(&self) -> Vec<(String, Option<String>, Option<String>)> {
        let db = self.db.read().unwrap();
        let ssh: std::collections::HashSet<&String> = db.ssh_keys.values().collect();
        db.owned
            .iter()
            .filter(|(name, o)| o.visibility == Visibility::Public && !ssh.contains(name))
            .filter_map(|(name, o)| {
                let a = db.accounts.get(&o.owner).filter(|a| !a.auto)?;
                Some((name.clone(), a.handle.clone(), o.description.clone()))
            })
            .collect()
    }

    /// Make an `anon-…` project the account's: `token` is a project token
    /// for it (or its `obsc_…` claim token). It becomes private and its
    /// tokens stop expiring.
    pub fn claim(&self, account: &str, project: &str, token: &str) -> Result<(), AccountError> {
        if !project.starts_with(ANON_PREFIX) {
            return Err(AccountError::BadName(format!("{project:?}: only anonymous (anon-…) projects can be claimed")));
        }
        let h = hash(token);
        let now = Self::now();
        let mut db = self.db.write().unwrap();
        let covers = db.projects.get(&h).is_some_and(|p| p.project == project && p.expires_unix.is_none_or(|e| e > now)) || db.claims.get(&h).is_some_and(|p| p == project);
        if !covers {
            return Err(AccountError::Forbidden(format!("that token is not a live token for {project}")));
        }
        if !db.accounts.contains_key(account) {
            return Err(AccountError::NotFound("account"));
        }
        match db.owned.get(project) {
            Some(o) if o.owner == account => return Ok(()),
            Some(_) => return Err(AccountError::AlreadyOwned(format!("{project} already belongs to an account (an SSH key's project is claimed with `ssh <server> login`)"))),
            None => {}
        }
        db.owned.insert(project.into(), Owned { owner: account.into(), visibility: Visibility::Private, created: now, description: None });
        // tokens issued while it was anonymous keep their expiry (they may have been shared while
        // the project was unlisted-but-open; review r3b): the owner mints lasting ones; the
        // claim links are spent
        db.claims.retain(|_, p| p != project);
        self.persist(&mut db).map_err(store)?;
        crate::files::bump_epoch(project);
        Ok(())
    }

    /// The anonymous project `token` can claim, and whether an account owns it already: `token` is
    /// a live `obsc_…` claim token, or a live project token of an `anon-…` project. None for
    /// anything else, the same whatever the project (only the token's holder learns its name).
    pub fn claim_target(&self, token: &str) -> Option<(String, bool)> {
        let h = hash(token);
        let now = Self::now();
        let db = self.db.read().unwrap();
        let project = db.claims.get(&h).cloned().or_else(|| db.projects.get(&h).filter(|p| p.project.starts_with(ANON_PREFIX) && p.expires_unix.is_none_or(|e| e > now)).map(|p| p.project.clone()))?;
        let owned = db.owned.contains_key(&project);
        Some((project, owned))
    }

    /// Mint a project token for one of the account's projects: (id, token).
    pub fn mint_token(&self, account: &str, project: &str, label: Option<String>, expires_days: Option<f64>) -> Result<(String, String), AccountError> {
        self.mint_token_with(account, project, label, expires_days, false, None)
    }

    /// [`Auth::mint_token`], with `spend`: the token may also stand for the
    /// account where that costs money (see [`Auth::token_spends`]).
    pub fn mint_token_with(&self, account: &str, project: &str, label: Option<String>, expires_days: Option<f64>, spend: bool, cred: Option<String>) -> Result<(String, String), AccountError> {
        let t = format!("obsp_{}", random_bytes(24).map_err(store)?.iter().map(|x| format!("{x:02x}")).collect::<String>());
        let h = hash(&t);
        let now = Self::now();
        let mut db = self.db.write().unwrap();
        if db.owned.get(project).is_none_or(|o| o.owner != account) {
            return Err(AccountError::NotFound("project"));
        }
        let label = label.map(|l| l.chars().filter(|c| !c.is_control()).take(100).collect());
        db.projects.insert(h.clone(), ProjectTok { project: project.into(), expires_unix: expires_days.filter(|d| *d > 0.0).map(|d| now + d * 86400.0), label, created: Some(now), last_used: None, spend, cred });
        self.persist(&mut db).map_err(store)?;
        Ok((handle("tok", &h), t))
    }

    /// Revoke a token (by `tok_…` id) of one of the account's projects.
    pub fn revoke_token(&self, account: &str, id: &str) -> Result<(), AccountError> {
        let mut db = self.db.write().unwrap();
        let owner_of = |p: &str| db.owned.get(p).map(|o| o.owner.clone());
        let h = db.projects.iter().find(|(h, p)| handle("tok", h) == id && owner_of(&p.project).as_deref() == Some(account)).map(|(h, _)| h.clone()).ok_or(AccountError::NotFound("token"))?;
        if let Some(p) = db.projects.get(&h) {
            crate::files::bump_epoch(&p.project);
        }
        db.projects.remove(&h);
        self.persist(&mut db).map_err(store)
    }

    /// `[{id, project, label, created, expires, last_used}]` for the account's projects.
    pub fn tokens_json(&self, account: &str) -> Vec<Value> {
        let db = self.db.read().unwrap();
        db.projects
            .iter()
            .filter(|(_, p)| db.owned.get(&p.project).is_some_and(|o| o.owner == account))
            .map(|(h, p)| json!({ "id": handle("tok", h), "project": p.project, "label": p.label, "created": p.created, "expires": p.expires_unix, "last_used": p.last_used, "spend": p.spend }))
            .collect()
    }

    /// Delete an account: its sessions, its projects' tokens, SSH routes
    /// and ownership. Returns the projects whose data the caller removes.
    pub fn delete_account(&self, account: &str) -> Result<Vec<String>, AccountError> {
        let mut db = self.db.write().unwrap();
        let acct = db.accounts.remove(account).ok_or(AccountError::NotFound("account"))?;
        if let Some(h) = &acct.handle {
            db.released_handles.insert(h.clone(), (acct.id.clone(), Self::now() + HANDLE_COOLDOWN));
        }
        let projects: Vec<String> = db.owned.iter().filter(|(_, o)| o.owner == account).map(|(n, _)| n.clone()).collect();
        for p in &projects {
            crate::files::bump_epoch(p);
        }
        let mine = |p: &str| projects.iter().any(|x| x == p);
        db.owned.retain(|_, o| o.owner != account);
        db.sessions.retain(|_, s| s.account != account);
        db.projects.retain(|_, p| !mine(&p.project));
        db.claims.retain(|_, p| !mine(p));
        db.ssh_keys.retain(|_, p| !mine(p));
        for c in &acct.creds {
            if let CredKind::Ssh { fingerprint, .. } = &c.kind {
                db.ssh_keys.remove(fingerprint);
            }
        }
        let gone: Vec<String> = db.runs.keys().filter(|r| mine(project_of(r))).cloned().collect();
        for r in gone {
            if let Some(Some(h)) = db.runs.remove(&r) {
                db.run_tokens.remove(&h);
            }
        }
        self.persist(&mut db).map_err(store)?;
        Ok(projects)
    }
}

/// How recently a session must have proven a credential to add or remove
/// one, mint a spending token or delete the account.
pub const REAUTH_SECS: f64 = 600.0;

/// How long a cookie retired by a session rotation still ends its family when a sign-out is sent
/// with it (a request that was in flight when the session rotated; review r22, R22-03). Short, as a
/// stolen copy of the old cookie can do this much too: sign that family out, nothing more (it does
/// not move the account's signed-URL epoch; review r23, R23-06).
pub const RETIRED_SECS: f64 = 300.0;

/// Retired cookies kept at most (memory only, about 200 B each); past this the oldest is forgotten
/// (review r23, R23-06).
pub const MAX_RETIRED: usize = 10_000;

/// Seconds a released handle (changed or its account deleted) is kept from others.
pub const HANDLE_COOLDOWN: f64 = 30.0 * 86400.0;

/// Projects one account may own.
pub const MAX_PROJECTS_PER_ACCOUNT: usize = 50;

/// Handles that would read as something they are not.
const RESERVED_HANDLES: &[&str] = &["admin", "administrator", "anon", "api", "app", "account", "auth", "help", "login", "logout", "me", "modgrad", "null", "official", "root", "security", "settings", "signin", "signup", "staff", "support", "system", "u", "www"];

/// Characters a project description may have.
pub const DESCRIPTION_MAX: usize = 200;

/// A project description: plain text of at most [`DESCRIPTION_MAX`] characters on one line (no
/// control characters, no newline, none of the invisible bidi or zero-width format characters
/// that could make it read differently from what it holds), trimmed; empty means none.
pub fn valid_description(t: &str) -> Result<Option<String>, String> {
    let t = t.trim();
    if t.chars().count() > DESCRIPTION_MAX {
        return Err(format!("a description is at most {DESCRIPTION_MAX} characters"));
    }
    let hidden = |c: char| c.is_control() || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}' | '\u{00AD}');
    if t.chars().any(hidden) {
        return Err("a description is one line of plain text (no control or invisible formatting characters)".into());
    }
    Ok((!t.is_empty()).then(|| t.to_string()))
}

/// A handle: 3-32 of `[a-z0-9-]`, starting with a letter or digit, not
/// ending in `-`, no `--`, and not reserved.
pub fn valid_handle(h: &str) -> Result<String, AccountError> {
    let h = h.trim().to_ascii_lowercase();
    let ok = (3..=32).contains(&h.len())
        && h.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !h.starts_with('-')
        && !h.ends_with('-')
        && !h.contains("--");
    if !ok {
        return Err(AccountError::BadName("a handle is 3-32 lowercase letters, digits and single hyphens".into()));
    }
    if RESERVED_HANDLES.contains(&h.as_str()) || h.starts_with("anon-") {
        return Err(AccountError::BadName(format!("{h:?} is reserved")));
    }
    Ok(h)
}

impl Auth {
    /// Set (or clear, with None) an account's public handle; unique.
    pub fn set_handle(&self, account: &str, handle: Option<&str>) -> Result<Option<String>, AccountError> {
        let h = handle.map(valid_handle).transpose()?;
        let mut db = self.db.write().unwrap();
        let now = Self::now();
        if let Some(h) = &h
            && (db.accounts.values().any(|a| a.id != account && a.handle.as_deref() == Some(h))
                // a handle let go stays with its last holder for a while: links to /u/<h> must not
                // turn into someone else's profile overnight (review r6)
                || db.released_handles.get(h).is_some_and(|(by, until)| by != account && *until > now))
        {
            return Err(AccountError::NameTaken);
        }
        let current = db.accounts.get(account).ok_or(AccountError::NotFound("account"))?.handle.clone();
        // one handle let go per cooling-off period: letting go of a second would end the first
        // one's hold (review r8) or reserve many (review r7); taking the held one back is fine
        let holding = db.released_handles.iter().find(|(name, (by, until))| by == account && *until > now && Some(*name) != h.as_ref()).map(|(n, _)| n.clone());
        if let (Some(_), Some(held)) = (current.as_ref().filter(|c| Some(*c) != h.as_ref()), &holding) {
            return Err(AccountError::Forbidden(format!("you let go of {held:?} recently; a handle can be changed again once it is free (30 days), or take {held:?} back")));
        }
        let a = db.accounts.get_mut(account).unwrap();
        let old = std::mem::replace(&mut a.handle, h.clone());
        if let Some(o) = old
            && Some(&o) != h.as_ref()
        {
            db.released_handles.insert(o, (account.to_string(), now + HANDLE_COOLDOWN));
        }
        if let Some(h) = &h {
            db.released_handles.remove(h);
        }
        self.persist(&mut db).map_err(store)?;
        Ok(h)
    }

    /// The account with this handle.
    pub fn by_handle(&self, handle: &str) -> Option<Account> {
        let h = handle.to_ascii_lowercase();
        self.db.read().unwrap().accounts.values().find(|a| a.handle.as_deref() == Some(h.as_str())).cloned()
    }

    /// Drop every credential for `project` (project tokens, claims, SSH key
    /// mappings, run tokens) without touching any account: what retention
    /// does before it deletes an unclaimed anonymous project's data.
    pub fn forget_project(&self, project: &str) -> Result<(), AccountError> {
        self.forget_project_if(project, || true)
    }

    /// [`Auth::forget_project`] if `still_idle` holds once the store is
    /// locked (retention re-checks a project written to since it was listed).
    pub fn forget_project_if(&self, project: &str, still_idle: impl FnOnce() -> bool) -> Result<(), AccountError> {
        let mut db = self.db.write().unwrap();
        if !still_idle() {
            return Err(AccountError::AlreadyOwned(format!("{project} was written to since it was listed")));
        }
        // retention: a project claimed since it was picked is not anonymous any more (review r3b)
        if db.owned.contains_key(project) {
            return Err(AccountError::AlreadyOwned(format!("{project} was claimed")));
        }
        crate::files::bump_epoch(project);
        db.projects.retain(|_, p| p.project != project);
        db.claims.retain(|_, p| p != project);
        db.ssh_keys.retain(|_, p| p != project);
        let gone: Vec<String> = db.runs.keys().filter(|r| project_of(r) == project).cloned().collect();
        for r in gone {
            if let Some(Some(h)) = db.runs.remove(&r) {
                db.run_tokens.remove(&h);
            }
        }
        self.persist(&mut db).map_err(store)
    }
}

/// Record a use: `last_used`, a passkey's new sign count, a migrated
/// key's missing public key line.
fn touch(a: &mut Account, kind: &CredKind, now: f64) {
    for c in a.creds.iter_mut().filter(|c| c.kind.key() == kind.key()) {
        c.last_used = Some(now);
        match (&mut c.kind, kind) {
            (CredKind::Passkey { sign_count, .. }, CredKind::Passkey { sign_count: n, .. }) => *sign_count = *n,
            (CredKind::Ssh { public_key: p @ None, .. }, CredKind::Ssh { public_key: Some(l), .. }) => *p = Some(l.clone()),
            (CredKind::External { display, .. }, CredKind::External { display: Some(n), .. }) => *display = Some(n.clone()),
            _ => {}
        }
    }
}

/// An SSH key's project belongs to the key's account.
fn own_key_project(db: &mut crate::auth::Db, kind: &CredKind, account: &str) {
    let CredKind::Ssh { fingerprint, .. } = kind else { return };
    let Some(p) = db.ssh_keys.get(fingerprint).cloned() else { return };
    let live_owner = db.owned.get(&p).is_some_and(|o| db.accounts.contains_key(&o.owner));
    if !live_owner {
        let created = db.owned.get(&p).map_or_else(modgrad_obs::now_unix, |o| o.created);
        let visibility = db.owned.get(&p).map_or(Visibility::Public, |o| o.visibility);
        let description = db.owned.get(&p).and_then(|o| o.description.clone());
        db.owned.insert(p, Owned { owner: account.into(), visibility, created, description });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{AuthConfig, PortalConfig};

    fn email(a: &str) -> CredKind {
        CredKind::Email { address: a.into() }
    }
    fn ssh(fp: &str) -> CredKind {
        CredKind::Ssh { fingerprint: fp.into(), public_key: Some(format!("ssh-ed25519 AAAA {fp}")), label: None, verified: true }
    }

    #[test]
    fn linking_rule() {
        let a = Auth::memory(AuthConfig::default());
        let s = a.sign_in(None, email("a@x.org")).unwrap();
        assert!(s.created && !s.linked);
        assert_eq!(a.sign_in(None, email("a@x.org")).unwrap(), SignIn { account: s.account.clone(), linked: false, created: false });
        let z = CredKind::Zafu { public_key: "ab".repeat(32) };
        assert_eq!(a.sign_in(Some(&s.account), z.clone()).unwrap(), SignIn { account: s.account.clone(), linked: true, created: false });
        let other = a.sign_in(None, email("b@x.org")).unwrap();
        a.new_session(&other.account, "ua").unwrap();
        assert_eq!(a.sign_in(Some(&other.account), z), Err(AccountError::CredTaken), "no silent merge");
        assert_eq!(a.sign_in(Some(&s.account), email("b@x.org")), Err(AccountError::CredTaken));
        assert_eq!(a.account(&s.account).unwrap().creds.len(), 2);
    }

    #[test]
    fn auto_ssh_account_folds_in_when_its_key_is_proven() {
        let a = Auth::memory(AuthConfig::default());
        let (project, new) = a.ssh_key_project_with("SHA256:k", Some("ssh-ed25519 AAAA k")).unwrap();
        assert!(new);
        let auto = a.owned(&project).unwrap().owner;
        assert!(a.account(&auto).unwrap().auto);
        let me = a.sign_in(None, email("me@x.org")).unwrap().account;
        let s = a.sign_in(Some(&me), ssh("SHA256:k")).unwrap();
        assert_eq!(s, SignIn { account: me.clone(), linked: true, created: false });
        assert!(a.account(&auto).is_none());
        assert_eq!(a.owned(&project).unwrap().owner, me, "the key's project came along");
        // a key whose account signed in on the web is a real account: 409
        let (_, _) = a.ssh_key_project_with("SHA256:j", Some("ssh-ed25519 AAAA j")).unwrap();
        let j = a.sign_in(None, ssh("SHA256:j")).unwrap().account;
        a.new_session(&j, "").unwrap();
        assert_eq!(a.sign_in(Some(&me), ssh("SHA256:j")), Err(AccountError::CredTaken));
    }

    /// Explore: an SSH key's project (public from its first connect) is never listed, neither while its
    /// account is automatic nor once the key is in a web account; a web account's public project is.
    #[test]
    fn explore_skips_ssh_key_projects() {
        let a = Auth::memory(AuthConfig::default());
        let names = |a: &Auth| a.explore_projects().into_iter().map(|(n, _, _)| n).collect::<Vec<_>>();
        let (project, _) = a.ssh_key_project_with("SHA256:k", Some("ssh-ed25519 AAAA k")).unwrap();
        assert_eq!(a.owned(&project).unwrap().visibility, Visibility::Public);
        assert!(names(&a).is_empty(), "an automatic account's project");
        let me = a.sign_in(None, email("me@x.org")).unwrap().account;
        a.sign_in(Some(&me), ssh("SHA256:k")).unwrap();
        assert_eq!(a.owned(&project).unwrap().owner, me);
        a.create_project(&me, "web-lab", Visibility::Public, false).unwrap();
        assert_eq!(names(&a), ["web-lab"], "the key's project stays out once the key is in a web account");
    }

    #[test]
    fn web_added_ssh_key_is_a_claim_until_proven() {
        let a = Auth::memory(AuthConfig::default());
        let me = a.sign_in(None, email("me@x.org")).unwrap().account;
        let id = a.add_ssh_key(&me, "SHA256:v", "ssh-ed25519 AAAA v", Some("laptop".into())).unwrap();
        assert_eq!(id, ssh("SHA256:v").id());
        // the door does not route an unconfirmed key
        assert_eq!(a.ssh_key_project_with("SHA256:v", None), Err(crate::AuthError::Unconfirmed));
        // proven by the account that added it: confirmed
        assert_eq!(a.sign_in(Some(&me), ssh("SHA256:v")).unwrap().account, me);
        let (p, new) = a.ssh_key_project_with("SHA256:v", None).unwrap();
        assert!(new);
        assert_eq!(a.owned(&p).unwrap().owner, me);
        // someone else pastes a key they do not hold; the holder proves it and wins
        let squatter = a.sign_in(None, email("s@x.org")).unwrap().account;
        a.add_ssh_key(&squatter, "SHA256:w", "ssh-ed25519 AAAA w", None).unwrap();
        let holder = a.sign_in(None, ssh("SHA256:w")).unwrap();
        assert!(holder.created && holder.account != squatter);
        assert_eq!(a.account(&squatter).unwrap().creds.len(), 1, "the claim is dropped");
        assert_eq!(a.add_ssh_key(&squatter, "SHA256:w", "ssh-ed25519 AAAA w", None), Err(AccountError::CredTaken));
    }

    #[test]
    fn last_cred_and_removal() {
        let a = Auth::memory(AuthConfig::default());
        let me = a.sign_in(None, email("me@x.org")).unwrap().account;
        assert_eq!(a.remove_cred(&me, &email("me@x.org").id()), Err(AccountError::LastCred));
        a.sign_in(Some(&me), CredKind::Zafu { public_key: "cd".repeat(32) }).unwrap();
        a.remove_cred(&me, &email("me@x.org").id()).unwrap();
        assert_eq!(a.remove_cred(&me, "cred_nope"), Err(AccountError::NotFound("credential")));
        // the address is free again
        assert!(a.sign_in(None, email("me@x.org")).unwrap().created);
    }

    #[test]
    fn sessions_slide_and_expire() {
        let a = Auth::memory(AuthConfig::default()).with_portal(PortalConfig { seen_every: 0.0, ..Default::default() });
        let me = a.sign_in(None, email("me@x.org")).unwrap().account;
        let c = a.new_session(&me, "firefox\n").unwrap();
        assert_eq!(c.len(), 43);
        assert_eq!(a.session(&c), Some(me.clone()));
        let list = a.sessions_json(&me, Some(&c));
        assert_eq!((list.len(), list[0]["current"].as_bool(), list[0]["ua"].as_str()), (1, Some(true), Some("firefox")));
        a.end_session_id(&me, list[0]["id"].as_str().unwrap()).unwrap();
        assert_eq!(a.session(&c), None);
        let short = Auth::memory(AuthConfig::default()).with_portal(PortalConfig { session_days: 1e-9, ..Default::default() });
        let me = short.sign_in(None, email("me@x.org")).unwrap().account;
        let c = short.new_session(&me, "").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert_eq!(short.session(&c), None);
        assert!(short.db.read().unwrap().sessions.is_empty() || { short.persist(&mut short.db.write().unwrap()).unwrap(); short.db.read().unwrap().sessions.is_empty() });
    }

    #[test]
    fn one_time_secrets() {
        let a = Auth::memory(AuthConfig::default());
        let t = a.email_token("me@x.org", None).unwrap();
        assert_eq!(a.consume_email(&t).unwrap(), "me@x.org");
        assert_eq!(a.consume_email(&t), Err(AccountError::BadToken), "single use");
        let s = a.ssh_login_token("SHA256:k", "ssh-ed25519 AAAA k").unwrap();
        assert_eq!(a.consume_ssh_login(&s).unwrap().0, "SHA256:k");
        assert_eq!(a.consume_ssh_login(&s), Err(AccountError::BadToken));
        a.put_challenge(b"chal", Challenge::Zafu { account: None }).unwrap();
        assert_eq!(a.take_challenge(b"chal"), Some(Challenge::Zafu { account: None }));
        assert_eq!(a.take_challenge(b"chal"), None);
        let x = Auth::memory(AuthConfig::default()).with_portal(PortalConfig { email_ttl: 1e-9, challenge_ttl: 1e-9, max_challenges: 1, ..Default::default() });
        let t = x.email_token("me@x.org", None).unwrap();
        x.put_challenge(b"c1", Challenge::Zafu { account: None }).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert_eq!(x.consume_email(&t), Err(AccountError::BadToken), "expired");
        assert_eq!(x.take_challenge(b"c1"), None, "expired");
        let y = Auth::memory(AuthConfig::default()).with_portal(PortalConfig { max_challenges: 1, ..Default::default() });
        y.put_challenge(b"c2", Challenge::Zafu { account: None }).unwrap();
        assert_eq!(y.put_challenge(b"c3", Challenge::Zafu { account: None }), Err(AccountError::Busy), "bounded");
    }

    #[test]
    fn in_memory_deadlines_are_monotonic_and_never_panic() {
        // review r27, R27-02: the in-memory secrets expire on `Instant`; odd lifetimes neither panic
        // nor live forever by accident
        let now = std::time::Instant::now();
        assert!(deadline(0.0) <= std::time::Instant::now() + std::time::Duration::from_millis(1));
        assert!(deadline(-5.0) <= std::time::Instant::now() && deadline(f64::NAN) <= std::time::Instant::now());
        assert!(deadline(1e300) > now + std::time::Duration::from_secs(10 * 365 * 86400), "too long is as long as can be");
        assert!(deadline(f64::INFINITY) > now);
        assert_eq!(span(-1.0), std::time::Duration::ZERO);
        assert_eq!(span(f64::NAN), std::time::Duration::ZERO);
        assert_eq!(span(1.5), std::time::Duration::from_millis(1500));
        let a = Auth::memory(AuthConfig::default());
        a.put_challenge_for(b"neg", Challenge::PasskeyLogin, -1.0).unwrap();
        assert_eq!(a.peek_challenge(b"neg"), None, "a negative lifetime is over at once");
        a.put_challenge_for(b"long", Challenge::PasskeyLogin, 1e300).unwrap();
        assert!(a.peek_challenge(b"long").is_some());
        let _: std::time::Instant = a.db.read().unwrap().challenges[&hash_bytes(b"long")].1;
    }

    #[test]
    fn projects_tokens_and_access() {
        let a = Auth::memory(AuthConfig::default());
        let me = a.sign_in(None, email("me@x.org")).unwrap().account;
        let you = a.sign_in(None, email("you@x.org")).unwrap().account;
        for bad in ["ab", "Abc", "-ab", "anon-x", "api", "a_b", &"x".repeat(41)] {
            assert!(matches!(a.create_project(&me, bad, Visibility::Private, false), Err(AccountError::BadName(_))), "{bad}");
        }
        a.create_project(&me, "mine", Visibility::Private, false).unwrap();
        assert_eq!(a.create_project(&you, "mine", Visibility::Private, false), Err(AccountError::NameTaken));
        a.add_project_token("ops").unwrap();
        assert_eq!(a.create_project(&me, "ops", Visibility::Private, false), Err(AccountError::NameTaken), "an operator's project");
        let mine = |acct: Option<&str>, cred: Cred| a.readable("mine", &Viewer { account: acct.map(String::from), cred });
        assert_eq!(mine(None, Cred::None), Access::SignedOut);
        assert_eq!(mine(Some(&you), Cred::None), Access::Denied);
        assert_eq!(mine(Some(&me), Cred::None), Access::Allowed);
        assert_eq!(mine(None, Cred::Project("mine".into())), Access::Allowed);
        // a run token reads its own run only (review r3), not the rest of a private project
        assert_eq!(mine(None, Cred::Run("mine/r".into())), Access::Denied);
        assert_eq!(a.readable_run("mine/r", &Viewer { account: None, cred: Cred::Run("mine/r".into()) }), Access::Allowed);
        assert_eq!(a.readable_run("mine/other", &Viewer { account: None, cred: Cred::Run("mine/r".into()) }), Access::Denied);
        assert_eq!(mine(None, Cred::Project("ops".into())), Access::Denied);
        assert_eq!(a.readable("ops", &Viewer::nobody()), Access::Open);
        assert_eq!(a.set_visibility(&you, "mine", Visibility::Public), Err(AccountError::NotFound("project")));
        a.set_visibility(&me, "mine", Visibility::Public).unwrap();
        assert_eq!(mine(None, Cred::None), Access::Open);
        // tokens
        assert_eq!(a.mint_token(&you, "mine", None, None), Err(AccountError::NotFound("project")));
        let (id, t) = a.mint_token(&me, "mine", Some("ci".into()), Some(7.0)).unwrap();
        assert!(id.starts_with("tok_") && t.starts_with("obsp_"));
        assert_eq!(a.cred(Some(&t)).unwrap(), Cred::Project("mine".into()));
        let list = a.tokens_json(&me);
        assert_eq!((list.len(), list[0]["label"].as_str()), (1, Some("ci")));
        assert!(!list[0].to_string().contains(&t), "listing never shows the token");
        assert_eq!(a.revoke_token(&you, &id), Err(AccountError::NotFound("token")));
        a.revoke_token(&me, &id).unwrap();
        assert!(a.cred(Some(&t)).is_err());
    }

    #[test]
    fn claim_anonymous_project() {
        let a = Auth::memory(AuthConfig::default());
        let me = a.sign_in(None, email("me@x.org")).unwrap().account;
        let p = a.new_anon_project().unwrap();
        assert!(p.expires_unix.is_some());
        assert!(matches!(a.claim(&me, &p.project, "obsp_wrong"), Err(AccountError::Forbidden(_))));
        assert!(matches!(a.claim(&me, "mine", &p.token), Err(AccountError::BadName(_))));
        a.claim(&me, &p.project, &p.token).unwrap();
        let o = a.owned(&p.project).unwrap();
        assert_eq!((o.owner.as_str(), o.visibility), (me.as_str(), Visibility::Private));
        // tokens issued while it was anonymous keep their expiry (review r3b); the claim link is spent
        assert!(!a.tokens_json(&me)[0]["expires"].is_null(), "pre-claim tokens still expire");
        let you = a.sign_in(None, email("you@x.org")).unwrap().account;
        assert!(matches!(a.claim(&you, &p.project, &p.claim), Err(AccountError::Forbidden(_))), "the claim link was used up");
        a.claim(&me, &p.project, &p.token).unwrap();
    }

    #[test]
    fn delete_account_takes_its_projects() {
        let a = Auth::memory(AuthConfig::default());
        let me = a.sign_in(None, email("me@x.org")).unwrap().account;
        a.create_project(&me, "mine", Visibility::Private, false).unwrap();
        let (_, t) = a.mint_token(&me, "mine", None, None).unwrap();
        let rt = a.register_run("mine/r", false).unwrap().unwrap();
        let c = a.new_session(&me, "").unwrap();
        assert_eq!(a.delete_account(&me).unwrap(), vec!["mine".to_string()]);
        assert_eq!(a.session(&c), None);
        assert!(a.cred(Some(&t)).is_err() && a.cred(Some(&rt)).is_err());
        assert!(a.owned("mine").is_none() && !a.name_known("mine"));
    }

    #[test]
    fn names_and_addresses() {
        assert_eq!(normalize_email("  Me@Example.ORG "), Some("me@example.org".into()));
        for bad in ["me", "me@x", "a@b@c.d", "me@x.org\r\nBcc: y@z.org", "<me@x.org>", "me @x.org", "@x.org"] {
            assert_eq!(normalize_email(bad), None, "{bad:?}");
        }
        assert!(check_project_name("my-proj-1").is_ok());
        assert_eq!(project_of("p/r/x"), "p");
    }

    #[test]
    fn review_r6_account_rules() {
        let a = Auth::memory(AuthConfig::default());
        // creation can be refused; signing in to an existing account cannot
        assert!(matches!(a.sign_in_gated(None, email("new@x.org"), || false, || true), Err(AccountError::RateLimited(_))));
        let me = a.sign_in(None, email("me@x.org")).unwrap().account;
        assert_eq!(a.sign_in_gated(None, email("me@x.org"), || false, || true).unwrap().account, me);
        // a passkey proven against another key than the stored one
        let pk = |k: &str| CredKind::Passkey { cred_id: "c1".into(), public_key: k.into(), alg: -8, sign_count: 0, label: None };
        a.sign_in(Some(&me), pk("K1")).unwrap();
        assert_eq!(a.sign_in(None, pk("K2")), Err(AccountError::CredTaken));
        assert_eq!(a.sign_in(None, pk("K1")).unwrap().account, me);
        // a session opened by a credential ends with it; others stay
        let by_key = a.new_session_with(&me, "", Some(&pk("K1"))).unwrap();
        let by_mail = a.new_session_with(&me, "", Some(&email("me@x.org"))).unwrap();
        a.remove_cred(&me, &pk("K1").id()).unwrap();
        assert_eq!(a.session(&by_key), None);
        assert_eq!(a.session(&by_mail).as_deref(), Some(me.as_str()));
        // a released handle waits for its last holder
        let you = a.sign_in(None, email("you@x.org")).unwrap().account;
        a.set_handle(&me, Some("alice")).unwrap();
        a.set_handle(&me, Some("alice2")).unwrap();
        assert_eq!(a.set_handle(&you, Some("alice")), Err(AccountError::NameTaken));
        a.set_handle(&me, Some("alice")).unwrap();
        a.delete_account(&me).unwrap();
        assert_eq!(a.set_handle(&you, Some("alice")), Err(AccountError::NameTaken));
        assert_eq!(a.set_handle(&you, Some("alice2")), Err(AccountError::NameTaken));
    }

    #[test]
    fn review_r22_session_families() {
        let a = Auth::memory(AuthConfig::default());
        let me = a.sign_in(None, email("me@x.org")).unwrap().account;
        let e = email("me@x.org");
        // a rotated cookie is retired for a while: a sign-out with it ends the family
        let c1 = a.new_session_with(&me, "", Some(&e)).unwrap();
        let other = a.new_session_with(&me, "", Some(&e)).unwrap();
        let c2 = a.rotate_session(&c1, "", &e).unwrap().unwrap();
        let c3 = a.rotate_session(&c2, "", &e).unwrap().unwrap();
        assert!(a.session(&c1).is_none() && a.session(&c2).is_none());
        a.end_session(&c1).unwrap();
        assert!(a.session(&c3).is_none(), "the oldest retired cookie still names the family");
        assert!(a.session(&other).is_some(), "another family stays");
        assert!(a.db.read().unwrap().retired.is_empty(), "the family's retired cookies are forgotten");
        // past RETIRED_SECS it names nothing
        let d1 = a.new_session_with(&me, "", Some(&e)).unwrap();
        let d2 = a.rotate_session(&d1, "", &e).unwrap().unwrap();
        a.db.write().unwrap().retired.values_mut().for_each(|r| r.expires -= RETIRED_SECS + 1.0);
        a.end_session(&d1).unwrap();
        assert!(a.session(&d2).is_some());
        // a session stored before r22 (no family) ends alone, and gets a family when it rotates
        let l1 = a.new_session_with(&me, "", Some(&e)).unwrap();
        let l2 = a.new_session_with(&me, "", Some(&e)).unwrap();
        for c in [&l1, &l2] {
            a.db.write().unwrap().sessions.get_mut(&hash(c)).unwrap().family.clear();
        }
        a.end_session(&l1).unwrap();
        assert!(a.session(&l1).is_none() && a.session(&l2).is_some());
        let l3 = a.rotate_session(&l2, "", &e).unwrap().unwrap();
        assert!(!a.db.read().unwrap().sessions[&hash(&l3)].family.is_empty());
        a.end_session(&l2).unwrap();
        assert!(a.session(&l3).is_none());
    }

    #[test]
    fn review_r7_account_rules() {
        let a = Auth::memory(AuthConfig::default());
        let me = a.sign_in(None, email("me@x.org")).unwrap().account;
        // linking needs a recent sign-in
        assert_eq!(a.sign_in_gated(Some(&me), email("two@x.org"), || true, || false), Err(AccountError::Reauth));
        // a stale session is fresh again once a credential of its account is proven in it
        let c = a.new_session_with(&me, "", Some(&email("me@x.org"))).unwrap();
        assert!(a.session_state(&c).unwrap().2);
        a.db.write().unwrap().sessions.get_mut(&hash(&c)).unwrap().created -= REAUTH_SECS + 1.0;
        assert!(!a.session_state(&c).unwrap().2);
        let n = a.rotate_session(&c, "", &email("me@x.org")).unwrap().unwrap();
        assert!(a.session_state(&c).is_none() && a.session_state(&n).unwrap().2);
        // a spending token goes with the credential that minted it
        a.sign_in(Some(&me), email("two@x.org")).unwrap();
        a.create_project(&me, "r7-lab", Visibility::Private, false).unwrap();
        let (_, t) = a.mint_token_with(&me, "r7-lab", None, None, true, Some(email("two@x.org").key())).unwrap();
        assert!(a.token_spends(&t));
        a.remove_cred(&me, &email("two@x.org").id()).unwrap();
        assert!(!a.token_spends(&t) && a.cred(Some(&t)).is_err());
        // one handle let go per cooling-off period: no cycling, and the first hold stands (r7, r8)
        let you = a.sign_in(None, email("you@x.org")).unwrap().account;
        a.set_handle(&me, Some("hh-one")).unwrap();
        a.set_handle(&me, Some("hh-two")).unwrap();
        assert!(matches!(a.set_handle(&me, Some("hh-three")), Err(AccountError::Forbidden(_))));
        assert!(matches!(a.set_handle(&me, None), Err(AccountError::Forbidden(_))));
        assert_eq!(a.set_handle(&you, Some("hh-one")), Err(AccountError::NameTaken));
        a.set_handle(&me, Some("hh-one")).unwrap();
        assert_eq!(a.set_handle(&you, Some("hh-two")), Err(AccountError::NameTaken));
    }

    #[test]
    fn a_stranger_cannot_bump_an_epoch() {
        let a = Auth::memory(AuthConfig::default());
        let me = a.sign_in(None, email("own@x.org")).unwrap().account;
        let you = a.sign_in(None, email("other@x.org")).unwrap().account;
        a.create_project(&me, "ep-lab", Visibility::Private, false).unwrap();
        let before = crate::files::epoch("ep-lab");
        assert!(a.set_visibility(&you, "ep-lab", Visibility::Public).is_err());
        assert!(a.claim(&you, "ep-lab", "obsp_nope").is_err());
        assert_eq!(crate::files::epoch("ep-lab"), before, "refused changes leave signed URLs alone");
        a.set_visibility(&me, "ep-lab", Visibility::Public).unwrap();
        assert_eq!(crate::files::epoch("ep-lab"), before + 1);
    }


    #[test]
    fn review_r23_retired_cookies_sign_out_and_are_bounded() {
        // R23-06: a sign-out with a cookie retired a moment ago ends that family only; the
        // account's signed URLs (its projects' epoch) stay. The live cookie's sign-out voids them
        let a = Auth::memory(AuthConfig::default());
        let e = email("r23@x.org");
        let me = a.sign_in(None, e.clone()).unwrap().account;
        a.create_project(&me, "r23-ep-lab", Visibility::Private, false).unwrap();
        let c1 = a.new_session_with(&me, "", Some(&e)).unwrap();
        let c2 = a.rotate_session(&c1, "", &e).unwrap().unwrap();
        let before = crate::files::epoch("r23-ep-lab");
        a.end_session(&c1).unwrap();
        assert!(a.session(&c2).is_none(), "the retired cookie still ends its family");
        assert_eq!(crate::files::epoch("r23-ep-lab"), before, "but no signed URL dies");
        let d = a.new_session_with(&me, "", Some(&e)).unwrap();
        a.end_session(&d).unwrap();
        assert_eq!(crate::files::epoch("r23-ep-lab"), before + 1, "the live cookie's sign-out voids them");
        // the map is capped: the oldest entry goes
        let now = Auth::now();
        {
            let mut db = a.db.write().unwrap();
            db.retired.clear();
            for i in 0..MAX_RETIRED {
                db.retired.insert(format!("h{i}"), crate::auth::Retired { account: me.clone(), family: format!("f{i}"), expires: now + 100.0 + i as f64 });
            }
        }
        let s1 = a.new_session_with(&me, "", Some(&e)).unwrap();
        let s2 = a.rotate_session(&s1, "", &e).unwrap().unwrap();
        let db = a.db.read().unwrap();
        assert_eq!(db.retired.len(), MAX_RETIRED);
        assert!(!db.retired.contains_key("h0") && db.retired.contains_key("h1"), "the oldest was evicted");
        assert!(db.retired.contains_key(&hash(&s1)) && db.sessions.contains_key(&hash(&s2)));
    }

    #[test]
    fn review_r23_sessions_end_at_the_absolute_lifetime() {
        // R23-03: a session slides while used, but its family ends `session_max_days` after its
        // first sign-in (rotations keep the start), however active
        let a = Auth::memory(AuthConfig::default());
        let e = email("r23-abs@x.org");
        let me = a.sign_in(None, e.clone()).unwrap().account;
        let max = a.portal.session_max_days * 86400.0;
        let c = a.new_session_with(&me, "", Some(&e)).unwrap();
        // 89 days in, last seen a moment ago: the slide stops at the family's end
        {
            let mut db = a.db.write().unwrap();
            let s = db.sessions.get_mut(&hash(&c)).unwrap();
            s.created -= max - 86400.0;
            s.written = 0.0;
        }
        assert!(a.session(&c).is_some());
        let s = a.db.read().unwrap().sessions[&hash(&c)].clone();
        assert!((s.expires - (s.created + max)).abs() < 1.0, "expires {} capped at created + max {}", s.expires, s.created + max);
        // a rotation keeps the start, so the new cookie ends with the family
        let r = a.rotate_session(&c, "", &e).unwrap().unwrap();
        let s = a.db.read().unwrap().sessions[&hash(&r)].clone();
        assert!(s.expires <= s.created + max + 1e-6);
        assert_eq!(a.refresh_cookie(&r), None, "just issued: no refresh");
        // past the end: nothing opens it, nothing rotates or refreshes it (also a session stored
        // before r23 whose `expires` is later)
        {
            let mut db = a.db.write().unwrap();
            let s = db.sessions.get_mut(&hash(&r)).unwrap();
            s.created -= 2.0 * 86400.0;
            s.expires = Auth::now() + 20.0 * 86400.0;
            s.issued = 0.0;
        }
        assert!(a.session(&r).is_none() && a.session_state(&r).is_none());
        assert_eq!(a.rotate_session(&r, "", &e).unwrap(), None);
        assert_eq!(a.refresh_cookie(&r), None);
    }

    #[test]
    fn review_r23_cookie_refresh_is_once_per_window_and_live_cookies_only() {
        // R23-03: the refresh re-sends only the family's live cookie, at most once per window, with
        // an age that ends at the session's expiry
        let a = Auth::memory(AuthConfig::default()).with_portal(PortalConfig { cookie_refresh: 60.0, ..PortalConfig::default() });
        let e = email("r23-ref@x.org");
        let me = a.sign_in(None, e.clone()).unwrap().account;
        let c = a.new_session_with(&me, "", Some(&e)).unwrap();
        assert_eq!(a.refresh_cookie(&c), None, "issued just now");
        a.db.write().unwrap().sessions.get_mut(&hash(&c)).unwrap().issued -= 61.0;
        let age = a.refresh_cookie(&c).expect("a day later: refreshed");
        assert!(age > 29 * 86400 && age <= 30 * 86400, "{age}");
        assert_eq!(a.refresh_cookie(&c), None, "of two reads, one refreshes");
        a.db.write().unwrap().sessions.get_mut(&hash(&c)).unwrap().issued -= 61.0;
        let n = a.rotate_session(&c, "", &e).unwrap().unwrap();
        assert_eq!(a.refresh_cookie(&c), None, "a retired cookie is never sent again");
        assert_eq!(a.refresh_cookie(&n), None, "the new cookie was just issued");
        assert_eq!(a.refresh_cookie("never-issued-cookie-value-000000000000000000"), None);
    }

    // docs/design/obs-external-identity.md §3, §4.1: the key is (issuer, subject); the display
    // name and any email play no part; old stores (no notices, no external kinds) load.
    #[test]
    fn external_identity_is_matched_by_issuer_and_subject_only() {
        use crate::auth::Issuer;
        let a = Auth::memory(AuthConfig::default());
        let hf = |sub: &str, d: &str| CredKind::External { issuer: Issuer::HuggingFace, subject: sub.into(), display: Some(d.into()) };
        let one = a.sign_in(None, hf("42", "alice")).unwrap();
        assert!(one.created);
        // renamed on the provider: same account
        let again = a.sign_in(None, hf("42", "alice-renamed")).unwrap();
        assert_eq!((again.account.as_str(), again.created), (one.account.as_str(), false));
        assert_eq!(a.account(&one.account).unwrap().creds[0].kind.label(), "alice-renamed (Hugging Face #42)");
        // same subject at another issuer, same display name: another identity
        let gh = a.sign_in(None, CredKind::External { issuer: Issuer::GitHub, subject: "42".into(), display: Some("alice".into()) }).unwrap();
        assert_ne!(gh.account, one.account);
        // an email equal to the display never merges
        let em = a.sign_in(None, email("alice@x.org")).unwrap();
        assert_ne!(em.account, one.account);
        // a stored account without the new fields still loads
        let old: Account = serde_json::from_str(r#"{"id":"acct_x","created":1.0,"creds":[{"kind":"email","address":"a@b.c","added":1.0}]}"#).unwrap();
        assert!(old.notices.is_empty());
        let ext: Credential = serde_json::from_str(r#"{"kind":"external","issuer":"huggingface","subject":"7","added":1.0}"#).unwrap();
        assert_eq!(ext.kind.key(), "ext:huggingface:7");
    }

    #[test]
    fn notices_are_bounded() {
        let a = Auth::memory(AuthConfig::default());
        let id = a.sign_in(None, email("n@x.org")).unwrap().account;
        for i in 0..80 {
            a.add_notice(&id, format!("n{i}")).unwrap();
        }
        let n = a.account(&id).unwrap().notices;
        assert_eq!((n.len(), n[0].text.as_str(), n[49].text.as_str()), (50, "n30", "n79"));
    }
}
