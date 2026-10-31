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

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct QuotaConfig {
    /// Bytes an account may store across its projects.
    pub account_bytes: Option<u64>,
    /// Bytes an anonymous (unclaimed) project may store.
    pub anon_bytes: Option<u64>,
    /// Runs one project may hold.
    pub runs_per_project: Option<usize>,
}

impl QuotaConfig {
    pub fn is_off(&self) -> bool {
        *self == QuotaConfig::default()
    }
}

#[derive(Default)]
pub struct Quota {
    pub cfg: QuotaConfig,
    root: Option<PathBuf>,
    /// project -> (bytes, when walked)
    cache: Mutex<HashMap<String, (u64, Instant)>>,
}

/// Who a project's bytes count against.
#[derive(Debug, Clone, PartialEq)]
pub enum Payer {
    Account(String),
    Anonymous(String),
    Unlimited,
}

fn gib(b: u64) -> String {
    if b >= 1 << 30 { format!("{:.2} GiB", b as f64 / (1u64 << 30) as f64) } else { format!("{:.1} MiB", b as f64 / (1u64 << 20) as f64) }
}

impl Quota {
    pub fn new(root: &Path, cfg: QuotaConfig) -> Quota {
        Quota { cfg, root: Some(root.to_path_buf()), cache: Mutex::default() }
    }

    pub fn payer(auth: &Auth, project: &str) -> Payer {
        match auth.owned(project) {
            Some(o) => Payer::Account(o.owner),
            None if project.starts_with(ANON_PREFIX) => Payer::Anonymous(project.to_string()),
            None => Payer::Unlimited,
        }
    }

    /// Bytes stored under `<root>/runs/<project>` (cached for [`TTL`]).
    pub fn project_bytes(&self, project: &str) -> u64 {
        let Some(root) = &self.root else { return 0 };
        if let Some((b, at)) = self.cache.lock().unwrap().get(project) {
            if at.elapsed() < TTL {
                return *b;
            }
        }
        let b = dir_size(&root.join("runs").join(project));
        self.cache.lock().unwrap().insert(project.to_string(), (b, Instant::now()));
        b
    }

    /// Count `bytes` just written to `project` (until the next walk).
    pub fn note(&self, project: &str, bytes: u64) {
        if let Some(e) = self.cache.lock().unwrap().get_mut(project) {
            e.0 += bytes;
        }
    }

    /// What `payer` stores now, and its limit (None = unlimited).
    pub fn usage(&self, auth: &Auth, payer: &Payer) -> (u64, Option<u64>) {
        match payer {
            Payer::Account(a) => (auth.projects_of(a).iter().map(|(p, _)| self.project_bytes(p)).sum(), self.cfg.account_bytes),
            Payer::Anonymous(p) => (self.project_bytes(p), self.cfg.anon_bytes),
            Payer::Unlimited => (0, None),
        }
    }

    /// May `project` take `extra` more bytes (and, with `new_run`, one more
    /// run, given it holds `runs` now)?
    pub fn check(&self, auth: &Auth, project: &str, extra: u64, new_run: bool, runs: usize) -> Result<(), AuthError> {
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
                    Payer::Account(_) => "this account's storage".to_string(),
                    _ => format!("anonymous project {project:?}"),
                };
                let hint = if matches!(payer, Payer::Anonymous(_)) { "sign in and claim the project for the larger free tier, or delete runs" } else { "delete runs or files to make room" };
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
        let _ = std::fs::remove_dir_all(&root);
    }
}
