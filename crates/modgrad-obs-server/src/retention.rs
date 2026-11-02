//! Retention for anonymous projects: an unclaimed `anon-…` project whose
//! newest write is older than `--anon-retention-days` is deleted (its runs,
//! files and sweeps, and every token, claim and run token for it). Claimed
//! (owned) projects are never touched; nor is anything else.
//!
//! Off by default. `--retention-dry-run` only reports what would go, so a
//! deploy can watch it for a while before letting it delete. A sweep runs
//! at startup and then hourly; each deletion (or would-be deletion) is
//! logged at info level.

use crate::auth::{ANON_PREFIX, Auth};
use crate::http::AppState;
use crate::ingest::IngestRequest;
use std::path::Path;
use std::time::Duration;
use tower::ServiceExt;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RetentionConfig {
    /// Days without a write after which an unclaimed anonymous project goes.
    pub anon_days: f64,
    /// Report only.
    pub dry_run: bool,
}

/// The newest modification time of a non-empty file under `d` (seconds
/// since the epoch), 0 if none. Directories and empty files do not count:
/// a server start creates missing empty stream files in every run, which
/// must not reset the idle clock.
fn newest(d: &Path) -> f64 {
    let mut t: f64 = 0.0;
    let mut stack = vec![d.to_path_buf()];
    while let Some(p) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&p) else { continue };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                stack.push(e.path());
            } else if ft.is_file() {
                let Ok(m) = e.metadata() else { continue };
                if m.len() == 0 {
                    continue;
                }
                if let Ok(x) = m.modified().map(|m| m.duration_since(std::time::UNIX_EPOCH).unwrap_or_default()) {
                    t = t.max(x.as_secs_f64());
                }
            }
        }
    }
    t
}

/// The newest write anywhere in a project (runs, boards, sweeps).
fn last_write(root: &Path, project: &str) -> f64 {
    ["runs", "boards", ".wandb-sweeps"].iter().map(|d| newest(&root.join(d).join(project))).fold(0.0, f64::max)
}

/// The mtimes of a project's top directories: a cheap "nothing new" check.
fn dir_marks(root: &Path, project: &str) -> Vec<Option<std::time::SystemTime>> {
    ["runs", "boards", ".wandb-sweeps"].iter().map(|d| std::fs::metadata(root.join(d).join(project)).and_then(|m| m.modified()).ok()).collect()
}

/// Unclaimed anonymous projects under `<root>/runs` idle for more than
/// `days` at `now`: (project, idle days).
pub fn expired(auth: &Auth, root: &Path, now: f64, days: f64) -> Vec<(String, f64)> {
    // a project is anything under runs/, boards/ or sweeps (one holding only boards: review r7)
    let mut names = std::collections::BTreeSet::new();
    for d in ["runs", "boards", ".wandb-sweeps"] {
        for e in std::fs::read_dir(root.join(d)).into_iter().flatten().flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                names.insert(e.file_name().to_string_lossy().to_string());
            }
        }
    }
    let mut out = Vec::new();
    for name in names {
        if !name.starts_with(ANON_PREFIX) || auth.owned(&name).is_some() {
            continue;
        }
        let idle = (now - last_write(root, &name)) / 86400.0;
        if idle > days {
            out.push((name, idle));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// One sweep: delete (or report) every expired project; returns how many.
pub async fn sweep(st: &AppState, root: &Path, cfg: RetentionConfig) -> usize {
    let (auth, r2) = (st.auth.clone(), root.to_path_buf());
    let gone = tokio::task::spawn_blocking(move || expired(&auth, &r2, modgrad_obs::now_unix(), cfg.anon_days)).await.unwrap_or_default();
    for (p, idle) in &gone {
        if cfg.dry_run {
            tracing::info!(project = %p, idle_days = format!("{idle:.1}"), "retention (dry run): would delete an unclaimed anonymous project");
            continue;
        }
        // tokens first: nothing can write to it while its data goes
        // written to since it was listed: not idle any more. The walk runs off the async workers
        // and outside the auth lock; under the lock only three directory mtimes are compared
        // (review r8)
        let (r3, p3) = (root.to_path_buf(), p.clone());
        let Ok((last, marks)) = tokio::task::spawn_blocking(move || (last_write(&r3, &p3), dir_marks(&r3, &p3))).await else { continue };
        if (modgrad_obs::now_unix() - last) / 86400.0 <= cfg.anon_days {
            continue;
        }
        if let Err(e) = st.auth.forget_project_if(p, || dir_marks(root, p) == marks) {
            tracing::warn!(project = %p, "retention: tokens: {e}");
            continue;
        }
        if let Err(e) = st.ingest.clone().oneshot(IngestRequest::DeleteProject { project: p.clone() }).await {
            tracing::warn!(project = %p, "retention: delete: {e}");
            continue;
        }
        let _ = std::fs::remove_dir_all(root.join(".wandb-sweeps").join(p));
        let _ = std::fs::remove_dir_all(root.join("boards").join(p));
        tracing::info!(project = %p, idle_days = format!("{idle:.1}"), "retention: deleted an unclaimed anonymous project");
    }
    gone.len()
}

/// Sweep at startup, then hourly.
pub async fn run(st: AppState, root: std::path::PathBuf, cfg: RetentionConfig) {
    let mut tick = tokio::time::interval(Duration::from_secs(3600));
    loop {
        tick.tick().await;
        sweep(&st, &root, cfg).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::AuthConfig;

    #[test]
    fn only_unclaimed_idle_anonymous_projects_expire() {
        let root = std::env::temp_dir().join(format!("obs-retention-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let auth = Auth::memory(AuthConfig::default());
        for p in ["anon-old", "anon-new", "team"] {
            std::fs::create_dir_all(root.join("runs").join(p).join("r")).unwrap();
            std::fs::write(root.join("runs").join(p).join("r/metrics.jsonl"), b"{}\n").unwrap();
        }
        let now = modgrad_obs::now_unix();
        // judged at "now + 40 days": everything written just now is 40 days idle
        let later = now + 40.0 * 86400.0;
        let e: Vec<String> = expired(&auth, &root, later, 30.0).into_iter().map(|(p, _)| p).collect();
        assert_eq!(e, vec!["anon-new".to_string(), "anon-old".to_string()], "anonymous only, never `team`");
        assert!(expired(&auth, &root, now, 30.0).is_empty(), "nothing is idle yet");
        // a project holding only boards expires too (review r7)
        std::fs::create_dir_all(root.join("boards/anon-boards")).unwrap();
        std::fs::write(root.join("boards/anon-boards/b.json"), b"{}").unwrap();
        assert!(expired(&auth, &root, later, 30.0).iter().any(|(p, _)| p == "anon-boards"));
        // an empty file created later (a server start) does not refresh a project
        std::fs::write(root.join("runs/anon-old/r/events.jsonl"), b"").unwrap();
        assert!(newest(&root.join("runs/anon-old")) <= now + 1.0);
        let _ = std::fs::remove_dir_all(&root);
    }
}
