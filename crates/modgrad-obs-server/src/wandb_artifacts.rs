//! W&B artifacts after `log_artifact`: the version index, and what
//! `use_artifact(...).download()` / `wandb.Api().artifact(...)` ask.
//!
//! An artifact version lives in its producing run's file store under
//! `artifacts/<collection>/<digest>/` (the files, as the SDK uploaded them,
//! and `wandb_manifest.json`). Next to them the server keeps
//! `.artifact.json` (collection, type, digest, aliases, metadata, state,
//! version index). Uploads cannot touch it (stored paths may not start with
//! `.`) and it is never served.
//!
//! Lookups scan the caller's project only: a version is found by
//! `<collection>:latest` (the highest version), `:v<N>`, or another alias
//! (the newest version carrying it, so re-using an alias moves it). Files
//! are handed out as signed download URLs (the SDK fetches them with no
//! credentials).

use crate::files::{clean_path, signed_download_url};
use crate::http::AppState;
use crate::wandb::{Caller, R, b64id, gql_err, seg, send, str_var};
use crate::wandb_read::{cursor, iso, may_read, offset_of, page_size, project_int, read_scope};
use crate::ingest::IngestRequest;
use crate::state::{AUTO_STEP, Record};
use axum::http::StatusCode;
use base64::Engine;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The server's record of one version, beside its files.
pub const META: &str = ".artifact.json";
/// Largest manifest the server reads (bytes): a parse costs ~20x this in
/// memory (review r8); 8 MiB is some 40k files.
const MAX_MANIFEST: u64 = 8 << 20;
/// Parsed manifests kept (a committed version's manifest does not change).
const MANIFEST_CACHE: usize = 8;
/// File names one listing may ask for.
const MAX_WANTED: usize = 10_000;
/// Most aliases one version keeps.
const MAX_ALIASES: usize = 64;

/// Version numbering is a read-then-write over the project: one at a time.
/// Committing numbers a version among its collection's: one at a time per
/// project (review r5: one lock for every tenant, held while parsing a
/// manifest of up to 64 MiB).
fn commit_lock(proj: &str) -> std::sync::Arc<Mutex<()>> {
    static LOCKS: std::sync::OnceLock<Mutex<std::collections::HashMap<String, std::sync::Arc<Mutex<()>>>>> = std::sync::OnceLock::new();
    let mut m = LOCKS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    if m.len() > 10_000 {
        m.retain(|_, l| std::sync::Arc::strong_count(l) > 1);
    }
    m.entry(proj.to_string()).or_default().clone()
}

/// One committed (or pending) version, as found on disk.
#[derive(Clone, Debug)]
pub(crate) struct Version {
    pub run: String,
    /// `artifacts/<collection>/<digest>` under the run's files.
    pub rel: String,
    /// The version's directory on disk.
    pub dir: PathBuf,
    pub meta: Value,
}

impl Version {
    fn index(&self) -> u64 {
        self.meta["version"].as_u64().unwrap_or(0)
    }
    fn aliases(&self) -> Vec<String> {
        self.meta["aliases"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect()).unwrap_or_default()
    }
}

fn read_meta(p: &Path) -> Option<Value> {
    let m = std::fs::symlink_metadata(p).ok()?;
    if !m.is_file() || m.len() > 1 << 20 {
        return None;
    }
    serde_json::from_slice(&std::fs::read(p).ok()?).ok()
}

fn write_meta(p: &Path, v: &Value) -> std::io::Result<()> {
    let tmp = p.with_file_name(format!(".artifact.json.tmp{}", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec(v)?)?;
    std::fs::rename(&tmp, p)
}

/// Record a new (pending) version: called by `CreateArtifact` (blocking).
pub(crate) fn record_pending(run_dir: &Path, rel: &str, run: &str, input: &Value) -> std::io::Result<()> {
    let dir = run_dir.join("files").join(rel);
    std::fs::create_dir_all(&dir)?;
    let p = dir.join(META);
    // the same digest logged again keeps its version (W&B deduplicates by digest)
    if read_meta(&p).is_some_and(|m| m["state"] == "COMMITTED") {
        return Ok(());
    }
    let aliases: Vec<String> = input["aliases"].as_array().map(|a| a.iter().filter_map(|x| x.get("alias").and_then(Value::as_str).or_else(|| x.as_str())).filter(|s| !s.is_empty() && s.len() <= 128).take(MAX_ALIASES).map(String::from).collect()).unwrap_or_default();
    let meta = json!({
        "collection": str_var(input, "artifactCollectionName").unwrap_or("artifact"),
        "type": str_var(input, "artifactTypeName").unwrap_or("unspecified"),
        "digest": str_var(input, "digest").unwrap_or(""),
        "description": input.get("description").cloned().filter(Value::is_string).unwrap_or(Value::Null),
        "metadata": input.get("metadata").cloned().filter(Value::is_string).unwrap_or(Value::Null),
        "aliases": aliases, "run": run, "step": input.get("historyStep").cloned().unwrap_or(Value::Null),
        "state": "PENDING", "created": modgrad_obs::now_unix(),
    });
    write_meta(&p, &meta)
}

/// Every version of `coll` in project `proj` that `c` may read (blocking).
fn scan(snap: &crate::state::Snapshot, c: &Caller, proj: &str, coll: &str) -> Vec<Version> {
    let prefix = format!("{proj}/");
    let sub = format!("artifacts/{}", seg(coll));
    let mut out = Vec::new();
    for (run, rc) in snap.runs.range(prefix.clone()..).take_while(|(k, _)| k.starts_with(&prefix)).filter(|(k, _)| may_read(c, k)) {
        let base = rc.dir.join("files").join(&sub);
        let Ok(rd) = std::fs::read_dir(&base) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if !e.file_type().is_ok_and(|t| t.is_dir()) || clean_path(&name).is_err() {
                continue;
            }
            if let Some(meta) = read_meta(&e.path().join(META)).filter(|m| m["collection"] == coll) {
                out.push(Version { run: run.clone(), rel: format!("{sub}/{name}"), dir: e.path(), meta });
            }
        }
    }
    out
}

fn committed(vs: Vec<Version>) -> Vec<Version> {
    let mut v: Vec<Version> = vs.into_iter().filter(|v| v.meta["state"] == "COMMITTED").collect();
    v.sort_by_key(|v| v.index());
    v
}

/// Mark a version committed and number it: called by `CommitArtifact`.
/// Returns its version index.
pub(crate) fn commit(snap: &crate::state::Snapshot, c: &Caller, proj: &str, run_dir: &Path, rel: &str) -> Result<u64, String> {
    let lock = commit_lock(proj);
    let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
    let p = run_dir.join("files").join(rel).join(META);
    let mut meta = read_meta(&p).ok_or("no pending artifact (CreateArtifact first)")?;
    if meta["state"] == "COMMITTED" {
        return Ok(meta["version"].as_u64().unwrap_or(0));
    }
    let coll = meta["collection"].as_str().unwrap_or("artifact").to_string();
    let others = committed(scan(snap, c, proj, &coll));
    let digest = meta["digest"].clone();
    let version = match others.iter().find(|v| v.meta["digest"] == digest) {
        Some(same) => same.index(),
        None => others.last().map_or(0, |v| v.index() + 1),
    };
    // size and file count from the uploaded manifest
    let man = read_manifest(&run_dir.join("files").join(rel));
    let contents = man.as_ref().and_then(|m| m["contents"].as_object().cloned()).unwrap_or_default();
    meta["size"] = json!(contents.values().filter_map(|e| e["size"].as_u64()).sum::<u64>());
    meta["file_count"] = json!(contents.len());
    meta["version"] = json!(version);
    meta["state"] = json!("COMMITTED");
    meta["committed"] = json!(modgrad_obs::now_unix());
    write_meta(&p, &meta).map_err(|e| e.to_string())?;
    Ok(version)
}

type CachedManifest = (PathBuf, u64, Option<std::time::SystemTime>, std::sync::Arc<Value>);
static MANIFESTS: Mutex<Vec<CachedManifest>> = Mutex::new(Vec::new());

/// The parsed manifest of a version, from a small cache keyed by path,
/// size and mtime: repeated file listings do not parse it again.
fn read_manifest(dir: &Path) -> Option<std::sync::Arc<Value>> {
    let p = dir.join("wandb_manifest.json");
    let m = std::fs::symlink_metadata(&p).ok()?;
    if !m.is_file() || m.len() > MAX_MANIFEST {
        return None;
    }
    let mtime = m.modified().ok();
    if let Some(hit) = MANIFESTS.lock().unwrap().iter().find(|(q, n, t, _)| *q == p && *n == m.len() && *t == mtime) {
        return Some(hit.3.clone());
    }
    let v = std::sync::Arc::new(serde_json::from_slice::<Value>(&std::fs::read(&p).ok()?).ok()?);
    let mut c = MANIFESTS.lock().unwrap();
    if c.len() >= MANIFEST_CACHE {
        c.remove(0);
    }
    c.push((p, m.len(), mtime, v.clone()));
    Some(v)
}

/// `<collection>[:<alias or vN>]`.
fn split_name(name: &str) -> (&str, &str) {
    name.rsplit_once(':').unwrap_or((name, "latest"))
}

/// The version an alias names: `latest` = highest, `vN` = index N, else the
/// newest version carrying the alias.
fn resolve<'a>(vs: &'a [Version], alias: &str) -> Option<&'a Version> {
    if alias == "latest" {
        return vs.last();
    }
    if let Some(n) = alias.strip_prefix('v').and_then(|n| n.parse::<u64>().ok()) {
        return vs.iter().find(|v| v.index() == n);
    }
    vs.iter().rev().find(|v| v.aliases().iter().any(|a| a == alias))
}

async fn lookup(st: &AppState, c: &Caller, proj: &str, coll: &str) -> Vec<Version> {
    let snap = st.read.snapshot();
    let c2 = Caller { cred: c.cred.clone(), token: String::new() };
    let (proj, coll) = (proj.to_string(), coll.to_string());
    tokio::task::spawn_blocking(move || committed(scan(&snap, &c2, &proj, &coll))).await.unwrap_or_default()
}

/// An artifact id for a found version (the same encoding `CreateArtifact` hands out).
fn id_of(v: &Version) -> String {
    let m = &v.meta;
    let step = m["step"].as_u64().map_or(String::new(), |s| s.to_string());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json!([v.run, m["collection"], m["type"], m["digest"], step]).to_string())
}

fn project_info(proj: &str, entity: &str) -> Value {
    json!({ "id": b64id("Project", proj), "internalId": project_int(proj).to_string(), "name": proj, "entity": { "name": entity } })
}

/// The aliases `v` holds among `all` (an alias reused by a newer version
/// has moved there; `latest` is the highest version's).
fn alias_list(v: &Version, all: &[Version], coll_json: &Value) -> Vec<Value> {
    let mut names = v.aliases();
    names.retain(|a| a != "latest" && resolve(all, a).is_some_and(|o| o.index() == v.index()));
    if all.last().is_some_and(|l| l.index() == v.index()) {
        names.push("latest".into());
    }
    names.push(format!("v{}", v.index()));
    names.into_iter().map(|a| json!({ "__typename": "ArtifactAlias", "id": b64id("ArtifactAlias", &format!("{}:{a}", v.rel)), "alias": a, "artifactCollection": coll_json })).collect()
}

/// `ArtifactFragment` for a version.
fn artifact_json(v: &Version, all: &[Version], proj: &str, entity: &str) -> Value {
    let m = &v.meta;
    let coll = m["collection"].as_str().unwrap_or("artifact");
    let seq = json!({ "__typename": "ArtifactSequence", "name": coll, "project": project_info(proj, entity) });
    json!({
        "__typename": "Artifact", "id": id_of(v), "artifactSequence": seq, "versionIndex": v.index(),
        "artifactType": { "name": m["type"] }, "description": m["description"], "metadata": m["metadata"],
        "ttlDurationSeconds": -2, "ttlIsInherited": true, "tags": [], "historyStep": m["step"].as_u64(),
        "state": "COMMITTED", "size": m["size"].as_u64().unwrap_or(0), "digest": m["digest"], "digestAlgorithm": "MANIFEST_MD5",
        "commitHash": null, "fileCount": m["file_count"].as_u64().unwrap_or(0),
        "createdAt": iso(m["created"].as_f64().unwrap_or(0.0)), "updatedAt": iso(m["committed"].as_f64().unwrap_or(0.0)),
        "aliases": alias_list(v, all, &seq),
    })
}

fn entity_of(v: &Value, proj: &str) -> String {
    str_var(v, "entity").or_else(|| str_var(v, "entityName")).filter(|e| !e.is_empty()).map(String::from).unwrap_or_else(|| proj.to_string())
}

/// A found version from an artifact id, if `c` may read its run.
async fn by_id(st: &AppState, c: &Caller, id: Option<&str>) -> R<Option<(Version, String)>> {
    let bad = || gql_err(StatusCode::BAD_REQUEST, "modgrad-obs: unknown artifact id");
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(id.filter(|i| i.len() <= 4096).ok_or_else(bad)?).map_err(|_| bad())?;
    let v: Vec<String> = serde_json::from_slice(&raw).map_err(|_| bad())?;
    let [run, coll, _ty, digest, _step]: [String; 5] = v.try_into().map_err(|_| bad())?;
    if !may_read(c, &run) {
        return Err(gql_err(StatusCode::FORBIDDEN, "modgrad-obs: this token may not read that artifact's project"));
    }
    let proj = crate::account::project_of(&run).to_string();
    let found = lookup(st, c, &proj, &coll).await.into_iter().find(|x| x.run == run && x.meta["digest"].as_str() == Some(digest.as_str()));
    Ok(found.map(|f| (f, proj)))
}

/// The artifact operations; `None` = not one of them.
pub(crate) async fn dispatch(st: &AppState, c: &Caller, op: &str, v: &Value, base: &str) -> Option<R<Value>> {
    Some(match op {
        // `use_artifact("name:alias")`, `Api().artifact("name:alias")`
        "ArtifactMembershipByName" => async {
            let proj = read_scope(c, str_var(v, "project"))?;
            let entity = entity_of(v, &proj);
            let (coll, alias) = split_name(str_var(v, "name").unwrap_or(""));
            let vs = lookup(st, c, &proj, coll).await;
            let membership = resolve(&vs, alias).map(|x| {
                let art = artifact_json(x, &vs, &proj, &entity);
                json!({ "__typename": "ArtifactCollectionMembership", "id": b64id("ArtifactCollectionMembership", &format!("{proj}/{coll}:v{}", x.index())),
                    "versionIndex": x.index(), "createdAt": art["createdAt"], "aliases": art["aliases"], "artifactCollection": art["artifactSequence"], "artifact": art })
            });
            Ok(json!({ "project": { "artifactCollectionMembership": membership } }))
        }
        .await,
        "ArtifactByID" => async {
            Ok(match by_id(st, c, str_var(v, "id")).await? {
                Some((x, proj)) => {
                    let all = lookup(st, c, &proj, x.meta["collection"].as_str().unwrap_or("")).await;
                    json!({ "artifact": artifact_json(&x, &all, &proj, &proj) })
                }
                None => json!({ "artifact": null }),
            })
        }
        .await,
        "FetchArtifactManifest" => async {
            Ok(match by_id(st, c, str_var(v, "id")).await? {
                Some((x, _)) => json!({ "artifact": { "currentManifest": { "file": { "directUrl": signed_download_url(base, &x.run, &format!("{}/wandb_manifest.json", x.rel)) } } } }),
                None => json!({ "artifact": null }),
            })
        }
        .await,
        // download URLs (`GetArtifactMembershipFileUrls`), and `artifact.files()`
        "GetArtifactMembershipFileUrls" | "ArtifactMembershipFiles" => async {
            let proj = read_scope(c, str_var(v, "project"))?;
            let coll = str_var(v, "collection").unwrap_or("");
            let vs = lookup(st, c, &proj, coll).await;
            let Some(x) = resolve(&vs, str_var(v, "alias").unwrap_or("latest")) else {
                return Ok(json!({ "project": { "artifactCollection": null } }));
            };
            let dir = x.dir.clone();
            let man = tokio::task::spawn_blocking(move || read_manifest(&dir)).await.ok().flatten().unwrap_or_else(|| std::sync::Arc::new(json!({})));
            // files in the manifest that the store holds under a plain path
            let want: std::collections::HashSet<&str> = v.get("fileNames").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).take(MAX_WANTED).collect()).unwrap_or_default();
            let empty = serde_json::Map::new();
            let contents = man["contents"].as_object().unwrap_or(&empty);
            let names: Vec<(&String, &Value)> = contents.iter().filter(|(k, _)| clean_path(k).is_ok() && (want.is_empty() || want.contains(k.as_str()))).collect();
            let (from, per) = (offset_of(str_var(v, "cursor")), page_size(v, "perPage", 1000));
            let mtime = iso(x.meta["committed"].as_f64().unwrap_or(0.0));
            let edges: Vec<Value> = names
                .iter()
                .skip(from)
                .take(per)
                .map(|(n, e)| {
                    let (path, url) = (format!("{}/{n}", x.rel), signed_download_url(base, &x.run, &format!("{}/{n}", x.rel)));
                    json!({ "node": { "__typename": "File", "id": b64id("File", &format!("{}/{path}", x.run)), "name": n, "url": url, "directUrl": url,
                        "sizeBytes": e["size"].as_u64().unwrap_or(0), "storagePath": path, "mimetype": null, "updatedAt": mtime,
                        "digest": e["digest"], "md5": e["digest"] } })
                })
                .collect();
            let end = (from + edges.len()).min(names.len());
            Ok(json!({ "project": { "artifactCollection": { "__typename": "ArtifactSequence", "artifactMembership": { "files": { "totalCount": names.len(),
                "pageInfo": { "__typename": "PageInfo", "endCursor": cursor(end), "hasNextPage": end < names.len() }, "edges": edges } } } } }))
        }
        .await,
        // the consumer run records what it used
        "UseArtifact" => async {
            let found = by_id(st, c, str_var(v, "artifactID")).await?;
            let Some((x, _)) = found else { return Err(gql_err(StatusCode::NOT_FOUND, "modgrad-obs: no such artifact")) };
            if let Some(run) = str_var(v, "runName") {
                let (_, id) = crate::wandb::run_id(st, c, str_var(v, "projectName"), run)?;
                if crate::wandb::exists(st, &id) {
                    let m = &x.meta;
                    let text = format!("artifact use {}/{}:v{} type={} from={}", crate::account::project_of(&x.run), m["collection"].as_str().unwrap_or(""), x.index(), m["type"].as_str().unwrap_or(""), x.run);
                    send(st, c, IngestRequest::Rows { run: id, records: vec![Record::Event { step: AUTO_STEP, t: None, text }] }).await?;
                }
            }
            let m = &x.meta;
            Ok(json!({ "useArtifact": { "artifact": { "id": id_of(&x), "digest": m["digest"], "description": m["description"], "state": "COMMITTED",
                "createdAt": iso(m["created"].as_f64().unwrap_or(0.0)), "metadata": m["metadata"] } } }))
        }
        .await,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ver(i: u64, aliases: &[&str]) -> Version {
        Version { run: "p/r".into(), rel: format!("artifacts/m/{i}"), dir: PathBuf::new(), meta: json!({ "version": i, "aliases": aliases, "collection": "m" }) }
    }

    #[test]
    fn aliases_resolve() {
        let vs = vec![ver(0, &["best"]), ver(1, &[]), ver(2, &["best", "prod"])];
        assert_eq!(resolve(&vs, "latest").map(Version::index), Some(2));
        assert_eq!(resolve(&vs, "v1").map(Version::index), Some(1));
        assert_eq!(resolve(&vs, "best").map(Version::index), Some(2), "a reused alias moves to the newest");
        assert!(resolve(&vs, "v9").is_none() && resolve(&vs, "nope").is_none() && resolve(&[], "latest").is_none());
        assert_eq!(split_name("m:v3"), ("m", "v3"));
        assert_eq!(split_name("m"), ("m", "latest"));
    }
}
