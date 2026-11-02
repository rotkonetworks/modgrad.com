//! Storage quotas: how much a project or account may store, checked on the
//! write path ([`crate::auth::Authed`] for ingest, [`crate::files`] for
//! uploads). Off by default (every limit `None`): a local or dev server
//! behaves as before; a public deploy sets the limits with flags.
//!
//! Who pays for a project's bytes:
//! * an **owned** project: its owner account, summed over all of that
//!   account's projects, against `account_bytes` (the free tier);
//! * an **anonymous** project (`anon-…`, not claimed): itself, against
//!   `anon_bytes`;
//! * anything else (operator-provisioned project tokens, dev-mode runs):
//!   unlimited.
//!
//! A project's usage is its directory size under `<root>/runs/<project>`,
//! from a walk cached for [`TTL`]; accepted writes are added to the cached
//! value, so between walks the count only errs upward by what ingest
//! framing adds. A write that would cross the limit is refused with
//! [`crate::auth::AuthError::Quota`] (HTTP 413, `code: "quota_exceeded"`);
//! finishing a run, its summary, config and metadata are never refused, so
//! a client that hits the limit can still end its run cleanly.

use crate::auth::{ANON_PREFIX, Auth, AuthError};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long a project's walked size is trusted.
pub const TTL: Duration = Duration::from_secs(30);

/// Largest config / summary / metadata merge, artifact metadata or sweep
/// config (serialized bytes). These rewrite a whole file per call, so they
/// are capped whether or not quotas are on.
pub const MAX_MERGE: usize = 64 << 10;

/// About how many bytes a write will add on disk (JSON lines; floats at
/// ~12 bytes, arrays as base64 of f32 plus framing), so a check sees the
/// request's own size before it is written, not after (review r3b).
pub fn approx_bytes(req: &crate::ingest::IngestRequest) -> u64 {
    use crate::ingest::IngestRequest as R;
    use crate::state::Record;
    use modgrad_obs::Item;
    let item = |k: &str, i: &Item| -> u64 {
        k.len() as u64
            + match i {
                Item::Scalar(_) => 16,
                Item::Histogram(h) => 12 * h.edges.len() as u64 + 8 * h.counts.len() as u64 + 32,
                Item::Tensor(t) => 6 * t.data.len() as u64 + 8 * t.shape.len() as u64 + 32,
            }
    };
    let rec = |r: &Record| -> u64 {
        48 + match r {
            Record::Log { items, .. } => items.iter().map(|(k, i)| item(k, i)).sum(),
            Record::Array { key, data, labels, shape, .. } => key.len() as u64 + 6 * (data.len() + labels.as_ref().map_or(0, Vec::len)) as u64 + 8 * shape.len() as u64,
            Record::Event { text, .. } => text.len() as u64,
            Record::Sample { sample, .. } => (sample.key.len() + sample.prompt.len() + sample.completion.len()) as u64 + sample.meta.as_ref().map_or(0, |m| m.to_string().len() as u64),
        }
    };
    match req {
        R::Log { items, .. } => 48 + items.iter().map(|(k, i)| item(k, i)).sum::<u64>(),
        R::LogArray { key, data, labels, .. } => 48 + key.len() as u64 + 6 * (data.len() + labels.as_ref().map_or(0, Vec::len)) as u64,
        R::Event { text, .. } => 48 + text.len() as u64,
        R::Rows { records, .. } => records.iter().map(rec).sum(),
        R::CreateRun { config, meta, .. } => 256 + config.to_string().len() as u64 + meta.as_ref().map_or(0, |m| m.to_string().len() as u64),
        R::Finish { summary, .. } | R::Summary { summary, .. } => summary.to_string().len() as u64,
        R::Config { config, .. } => config.to_string().len() as u64,
        R::Meta { extra, .. } => extra.to_string().len() as u64,
        R::DeleteProject { .. } => 0,
    }
}

/// Largest a run's merged files (config.json, summary.json) may grow.
pub const MAX_MERGED_FILE: u64 = 1 << 20;

/// Deepest nesting a stored JSON value (config, summary, board, sweep) may have.
pub const MAX_DEPTH: usize = 32;

pub(crate) fn depth(v: &serde_json::Value) -> usize {
    match v {
        serde_json::Value::Array(a) => 1 + a.iter().map(depth).max().unwrap_or(0),
        serde_json::Value::Object(o) => 1 + o.values().map(depth).max().unwrap_or(0),
        _ => 0,
    }
}

/// Refuse a merge-style payload over [`MAX_MERGE`] or nested deeper than
/// [`MAX_DEPTH`] (review r5: deep nesting written pretty-printed took ~100x
/// its charged size; files are written compact now, depth is bounded too).
pub fn check_merge(what: &str, v: &serde_json::Value) -> Result<usize, AuthError> {
    if depth(v) > MAX_DEPTH {
        return Err(AuthError::Quota(format!("a {what} nests at most {MAX_DEPTH} levels")));
    }
    let n = serde_json::to_vec(v).map(|b| b.len()).unwrap_or(usize::MAX);
    if n > MAX_MERGE {
        return Err(AuthError::Quota(format!("a {what} is at most {} KiB per call ({} KiB sent); log large values as metrics, arrays or files", MAX_MERGE >> 10, n >> 10)));
    }
    Ok(n)
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct QuotaConfig {
    /// Bytes an account may store across its projects.
    pub account_bytes: Option<u64>,
    /// Bytes an anonymous (unclaimed) project may store.
    pub anon_bytes: Option<u64>,
    /// Runs one project may hold.
    pub runs_per_project: Option<usize>,
    /// The account tier only for accounts holding an email credential; the
    /// others (zafu, passkey or SSH keys alone, which cost nothing to make)
    /// get the anonymous allowance until they add an address.
    pub tier_needs_email: bool,
}

impl QuotaConfig {
    pub fn is_off(&self) -> bool {
        *self == QuotaConfig::default()
    }
}

/// The most free bytes a [`DiskFloor`] is asked about at a time: one `statvfs` a second.
const FREE_TTL: Duration = Duration::from_secs(1);
/// The default floor of free space on the data volume (`--min-free-gb`).
pub const DEFAULT_MIN_FREE: u64 = 4 << 30;

/// An app-level floor of free space on the volume holding the data (review r17, R17-03). The
/// per-tenant quotas bound each tenant, not the sum: free anonymous projects are cheap to make, so
/// many of them can fill the disk, and a full disk stops the auth store and the meta database
/// too. Below the floor new projects, new runs, appends and uploads are refused with 507 and
/// `Retry-After`; reads, sign-in and deletes keep working, so space can be freed.
pub struct DiskFloor {
    floor: std::sync::atomic::AtomicU64,
    root: Mutex<Option<PathBuf>>,
    /// (free bytes, when asked)
    cache: Mutex<Option<(u64, Instant)>>,
    /// Free bytes to report instead of asking the volume (a test hook); `u64::MAX` = ask.
    fake: std::sync::atomic::AtomicU64,
}

impl Default for DiskFloor {
    fn default() -> DiskFloor {
        DiskFloor { floor: 0.into(), root: Mutex::new(None), cache: Mutex::new(None), fake: u64::MAX.into() }
    }
}

/// Free bytes (available to an unprivileged process) on the volume holding `dir`.
pub fn free_bytes(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut s = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: `c` is a NUL-terminated path and `s` is a statvfs-sized buffer; the struct is only
    // read after statvfs reported success.
    unsafe {
        if libc::statvfs(c.as_ptr(), s.as_mut_ptr()) != 0 {
            return None;
        }
        let s = s.assume_init();
        Some((s.f_bavail as u64).saturating_mul(s.f_frsize as u64))
    }
}

impl DiskFloor {
    /// Hold `root`'s volume to `floor` free bytes (0 = off).
    pub fn set(&self, root: &Path, floor: u64) {
        *self.root.lock().unwrap_or_else(|e| e.into_inner()) = Some(root.to_path_buf());
        self.floor.store(floor, std::sync::atomic::Ordering::Relaxed);
        *self.cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Test hook: report `free` bytes instead of asking the volume (`None` = ask again).
    pub fn fake_free(&self, free: Option<u64>) {
        self.fake.store(free.unwrap_or(u64::MAX), std::sync::atomic::Ordering::Relaxed);
        *self.cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn free(&self) -> Option<u64> {
        let fake = self.fake.load(std::sync::atomic::Ordering::Relaxed);
        if fake != u64::MAX {
            return Some(fake);
        }
        let mut c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((b, at)) = *c {
            if at.elapsed() < FREE_TTL {
                return Some(b);
            }
        }
        let root = self.root.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
        let b = free_bytes(&root)?;
        *c = Some((b, Instant::now()));
        Some(b)
    }

    /// May the server take a write now? A volume that cannot be asked is not a reason to refuse.
    pub fn check(&self) -> Result<(), AuthError> {
        let floor = self.floor.load(std::sync::atomic::Ordering::Relaxed);
        if floor == 0 {
            return Ok(());
        }
        match self.free() {
            Some(free) if free < floor => Err(AuthError::DiskFull(format!("the server's disk is nearly full ({} free, it keeps {} spare): no new data is accepted for now; retry in a few minutes", gib(free), gib(floor)))),
            _ => Ok(()),
        }
    }
}

#[derive(Default)]
pub struct Quota {
    pub cfg: QuotaConfig,
    /// The free-space floor of the data volume (review r17, R17-03).
    pub disk: DiskFloor,
    root: Option<PathBuf>,
    /// project -> (bytes, when walked)
    cache: Mutex<HashMap<String, (u64, Instant)>>,
}

/// Who a project's bytes count against.
#[derive(Debug, Clone, PartialEq)]
pub enum Payer {
    /// An account's projects together; `small`: held to the anonymous
    /// allowance (made implicitly, or no email address), still summed over
    /// all of its projects.
    Account { id: String, small: bool },
    Anonymous(String),
    Unlimited,
}

fn gib(b: u64) -> String {
    if b >= 1 << 30 { format!("{:.2} GiB", b as f64 / (1u64 << 30) as f64) } else { format!("{:.1} MiB", b as f64 / (1u64 << 20) as f64) }
}

impl Quota {
    pub fn new(root: &Path, cfg: QuotaConfig) -> Quota {
        Quota { cfg, disk: DiskFloor::default(), root: Some(root.to_path_buf()), cache: Mutex::default() }
    }

    pub fn payer(auth: &Auth, project: &str) -> Payer {
        match auth.owned(project) {
            // an account made implicitly (an SSH or zafu key never signed in on the web), or with no
            // email address, is as cheap to make as an anonymous project: it gets that allowance
            // instead of the free tier, summed over all of its projects (review r3b)
            Some(o) => {
                let small = auth.account(&o.owner).is_some_and(|a| auth.quota.small_account(&a));
                Payer::Account { id: o.owner, small }
            }
            None if project.starts_with(ANON_PREFIX) => Payer::Anonymous(project.to_string()),
            None => Payer::Unlimited,
        }
    }

    /// Bytes stored for `project`: `<root>/runs/<project>` plus its W&B
    /// sweeps (`<root>/.wandb-sweeps/<project>`), cached for [`TTL`].
    pub fn project_bytes(&self, project: &str) -> u64 {
        let Some(root) = &self.root else { return 0 };
        if let Some((b, at)) = self.cache.lock().unwrap().get(project) {
            if at.elapsed() < TTL {
                return *b;
            }
        }
        let b = dir_size(&root.join("runs").join(project)) + dir_size(&root.join(".wandb-sweeps").join(project)) + dir_size(&root.join("boards").join(project));
        self.cache.lock().unwrap().insert(project.to_string(), (b, Instant::now()));
        b
    }

    /// Count `bytes` just written to `project` (until the next walk).
    pub fn note(&self, project: &str, bytes: u64) {
        if let Some(e) = self.cache.lock().unwrap().get_mut(project) {
            e.0 += bytes;
        }
    }

    /// Held to the anonymous allowance: made implicitly, or (with
    /// `tier_needs_email`) holding no email credential.
    pub fn small_account(&self, a: &crate::auth::Account) -> bool {
        a.auto || (self.cfg.tier_needs_email && !a.creds.iter().any(|c| c.kind.kind() == "email"))
    }

    /// What `payer` stores now, and its limit (None = unlimited).
    pub fn usage(&self, auth: &Auth, payer: &Payer) -> (u64, Option<u64>) {
        match payer {
            Payer::Account { id, small } => (auth.projects_of(id).iter().map(|(p, _)| self.project_bytes(p)).sum(), if *small { self.cfg.anon_bytes } else { self.cfg.account_bytes }),
            Payer::Anonymous(p) => (self.project_bytes(p), self.cfg.anon_bytes),
            Payer::Unlimited => (0, None),
        }
    }

    /// May `project` take `extra` more bytes (and, with `new_run`, one more
    /// run, given it holds `runs` now)?
    pub fn check(&self, auth: &Auth, project: &str, extra: u64, new_run: bool, runs: usize) -> Result<(), AuthError> {
        self.disk.check()?;
        if self.cfg.is_off() {
            return Ok(());
        }
        let payer = Quota::payer(auth, project);
        if payer == Payer::Unlimited {
            return Ok(());
        }
        if new_run {
            if let Some(max) = self.cfg.runs_per_project {
                if runs >= max {
                    return Err(AuthError::Quota(format!("project {project:?} holds {runs} runs, the most a project may hold ({max}); delete runs or use another project")));
                }
            }
        }
        let (used, limit) = self.usage(auth, &payer);
        if let Some(limit) = limit {
            if used + extra > limit {
                let who = match &payer {
                    Payer::Account { .. } => "this account's storage".to_string(),
                    _ => format!("anonymous project {project:?}"),
                };
                let hint = match &payer {
                    Payer::Account { small: true, .. } => "add an email address to the account for the larger free tier, or delete runs",
                    Payer::Anonymous(_) => "sign in and claim the project for the larger free tier, or delete runs",
                    _ => "delete runs or files to make room",
                };
                return Err(AuthError::Quota(format!("{who} is full: {} of {} used; {hint}", gib(used), gib(limit))));
            }
        }
        Ok(())
    }
}

pub(crate) fn dir_size(d: &Path) -> u64 {
    let mut n = 0;
    let mut stack = vec![d.to_path_buf()];
    while let Some(p) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&p) else { continue };
        for e in rd.flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => stack.push(e.path()),
                Ok(t) if t.is_file() => n += e.metadata().map(|m| m.len()).unwrap_or(0),
                _ => {}
            }
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::AuthConfig;

    #[test]
    fn anonymous_limit_and_run_cap() {
        let root = std::env::temp_dir().join(format!("obs-quota-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let auth = Auth::memory(AuthConfig::default());
        let anon = auth.new_anon_project().unwrap().project;
        std::fs::create_dir_all(root.join("runs").join(&anon).join("r1")).unwrap();
        std::fs::write(root.join("runs").join(&anon).join("r1/metrics.jsonl"), vec![b'x'; 1000]).unwrap();
        let q = Quota::new(&root, QuotaConfig { anon_bytes: Some(1500), runs_per_project: Some(2), ..Default::default() });
        assert!(q.check(&auth, &anon, 400, false, 1).is_ok());
        let e = q.check(&auth, &anon, 600, false, 1).unwrap_err();
        assert!(matches!(&e, AuthError::Quota(m) if m.contains("claim")), "{e}");
        q.note(&anon, 400);
        assert!(q.check(&auth, &anon, 200, false, 1).is_err(), "noted bytes count before the next walk");
        assert!(q.check(&auth, &anon, 0, true, 2).is_err(), "run cap");
        // operator projects are not metered; off = everything allowed
        assert!(q.check(&auth, "team", u64::MAX / 2, true, 10_000).is_ok());
        assert!(Quota::default().check(&auth, &anon, u64::MAX / 2, true, 10_000).is_ok());
        // sweeps are stored beside the runs and count too
        std::fs::create_dir_all(root.join(".wandb-sweeps").join(&anon)).unwrap();
        std::fs::write(root.join(".wandb-sweeps").join(&anon).join("s.json"), vec![b'x'; 2000]).unwrap();
        let q = Quota::new(&root, QuotaConfig { anon_bytes: Some(2500), ..Default::default() });
        assert!(q.check(&auth, &anon, 0, false, 1).is_err(), "1000 run bytes + 2000 sweep bytes > 2500");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn keys_alone_get_the_anonymous_allowance() {
        use crate::auth::CredKind;
        let root = std::env::temp_dir().join(format!("obs-quota-tier-{}", std::process::id()));
        let auth = Auth::memory(AuthConfig::default()).with_quota(&root, QuotaConfig { tier_needs_email: true, account_bytes: Some(1 << 30), ..Default::default() });
        // a zafu-only account owning a project
        let z = auth.sign_in(None, CredKind::Zafu { public_key: "ab".repeat(32) }).unwrap().account;
        auth.create_project(&z, "zlab", crate::auth::Visibility::Private, false).unwrap();
        assert_eq!(Quota::payer(&auth, "zlab"), Payer::Account { id: z.clone(), small: true });
        // the same account with an email address: the account tier
        auth.sign_in(Some(&z), CredKind::Email { address: "z@x.org".into() }).unwrap();
        assert_eq!(Quota::payer(&auth, "zlab"), Payer::Account { id: z, small: false });
    }

    #[test]
    fn per_address_windows() {
        let p = crate::portal::Portal::default();
        for _ in 0..3 {
            assert!(p.allow("t", "1.1.1.1", (3, 60.0), 0.0));
        }
        assert!(!p.allow("t", "1.1.1.1", (3, 60.0), 1.0));
        assert!(p.allow("u", "1.1.1.1", (3, 60.0), 1.0), "another kind has its own window");
        assert!(p.allow("t", "1.1.1.1", (3, 60.0), 61.0), "the window slides");
    }

    #[test]
    fn merges_are_capped() {
        assert!(check_merge("config update", &serde_json::json!({ "lr": 0.1 })).is_ok());
        let big = serde_json::json!({ "blob": "x".repeat(MAX_MERGE) });
        assert!(matches!(check_merge("config update", &big), Err(AuthError::Quota(m)) if m.contains("at most 64 KiB")));
    }

    #[test]
    fn anonymous_projects_are_rate_limited() {
        let p = crate::portal::Portal::default();
        for _ in 0..crate::portal::ANON_PER_IP_HOUR {
            assert!(p.allow_anon("1.2.3.4", 1000.0));
        }
        assert!(!p.allow_anon("1.2.3.4", 1000.0), "per address");
        assert!(p.allow_anon("5.6.7.8", 1000.0), "another address is not affected");
        assert!(p.allow_anon("1.2.3.4", 1000.0 + 3600.0), "the window slides");
    }
}
