//! W&B sweeps through the door: `wandb.sweep(config)` and
//! `wandb.agent(sweep_id, function=...)`, run by this server.
//!
//! * `UpsertSweep` stores the sweep (its YAML config, parsed and checked)
//!   under `<root>/.wandb-sweeps/<project>/<id>.json` (a dot directory: never
//!   served as a file), or changes its state (pause / resume / cancel).
//! * `CreateAgent` registers an agent; `Heartbeat` hands it the next run
//!   (`{"type": "run", "run_id", "args": {k: {"value": v}}}`) when it has
//!   none running, and `exit` once the sweep is exhausted, finished or
//!   cancelled. The run's own `wandb.init()` then carries the sweep id
//!   (`meta.extra.sweep_id`, as the Python client's sweeps).
//! * `SweepWithRuns` / `GetSweepState` / `Sweep`: the sweep and its runs.
//!
//! Search: `grid` (every combination of `value` / `values`, nested
//! `parameters` too) and `random` (the W&B distributions). `bayes` runs as
//! random search, with a validation warning saying so; `early_terminate`
//! is accepted and not applied. `run_cap` caps the runs handed out.
//!
//! Scoping: a sweep belongs to a project; only that project's token may
//! create, change, read or heartbeat it (agent ids are checked on every
//! call). Configs are capped in size, nesting and grid size.

use crate::auth::Cred;
use crate::http::AppState;
use crate::wandb::{Caller, R, b64id, gql_err, str_var};
use crate::wandb_read::{iso, load_info, project_int, read_scope};
use axum::http::StatusCode;
use base64::Engine;
use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::sync::Mutex;

/// Largest sweep config (YAML bytes).
pub const MAX_CONFIG: usize = 64 << 10;
/// Most grid combinations, and most runs one sweep hands out.
pub const MAX_RUNS: usize = 10_000;
/// Deepest indentation / flow nesting a config may use.
const MAX_NEST: usize = 32;
/// Most runs a sweep query lists.
const MAX_LIST: usize = 1000;

/// A sweep's file is read-modify-written: one writer per sweep (other
/// sweeps, and other tenants, are not held up).
fn sweep_lock(proj: &str, id: &str) -> std::sync::Arc<Mutex<()>> {
    static LOCKS: std::sync::OnceLock<Mutex<std::collections::HashMap<String, std::sync::Arc<Mutex<()>>>>> = std::sync::OnceLock::new();
    let mut m = LOCKS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    if m.len() > 10_000 {
        m.retain(|_, l| std::sync::Arc::strong_count(l) > 1);
    }
    m.entry(format!("{proj}/{id}")).or_default().clone()
}

/// Runs a sweep has handed out: a counter in its file (older files kept
/// the list there) plus an append-only `<id>.handed.jsonl` of
/// `{run, i, at}`. A run's parameters are `params(search, i)`, so they are
/// never stored.
fn handed_count(s: &Value) -> usize {
    s["handed_n"].as_u64().map(|n| n as usize).or_else(|| s["handed"].as_array().map(Vec::len)).unwrap_or(0)
}

fn handed_runs(dir: &std::path::Path, id: &str, s: &Value) -> Vec<String> {
    let mut out: Vec<String> = s["handed"].as_array().map(|a| a.iter().filter_map(|h| h["run"].as_str().map(String::from)).collect()).unwrap_or_default();
    if let Ok(t) = std::fs::read_to_string(dir.join(format!("{id}.handed.jsonl"))) {
        out.extend(t.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter_map(|h| h["run"].as_str().map(String::from)));
    }
    out
}

fn bad(msg: impl Into<String>) -> axum::response::Response {
    gql_err(StatusCode::BAD_REQUEST, format!("modgrad-obs: {}", msg.into()))
}

/// Sweeps write as well as read: a project token for this project only.
fn scope(c: &Caller, project: Option<&str>) -> R<String> {
    if !matches!(c.cred, Cred::Project(_)) {
        return Err(gql_err(StatusCode::FORBIDDEN, "modgrad-obs: sweeps need a project token (WANDB_API_KEY=obsp_...)"));
    }
    read_scope(c, project)
}

fn sweeps_dir(st: &AppState, proj: &str) -> PathBuf {
    st.read.snapshot().root.join(".wandb-sweeps").join(proj)
}

/// A sweep id: 8 of `[a-z0-9]`, as W&B's.
fn new_id() -> String {
    const A: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    crate::auth::random_bytes(8).unwrap_or_default().iter().map(|b| A[*b as usize % A.len()] as char).collect()
}

/// `entity/project/id`, `project/id` or `id` -> id, if it is one.
fn id_of(s: &str) -> Option<String> {
    let id = s.rsplit('/').next()?.trim();
    (!id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')).then(|| id.to_string())
}

fn uniform() -> f64 {
    let b = crate::auth::random_bytes(8).unwrap_or_else(|_| vec![0; 8]);
    let n = u64::from_le_bytes(b[..8].try_into().unwrap_or([0; 8]));
    (n >> 11) as f64 / (1u64 << 53) as f64
}

fn normal() -> f64 {
    let (u, v) = (uniform().max(f64::MIN_POSITIVE), uniform());
    (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
}

// ------------------------------------------------------------- config

/// The sweep's YAML as JSON (refusing aliases, deep nesting, large input).
pub fn parse_config(text: &str) -> Result<Value, String> {
    if text.len() > MAX_CONFIG {
        return Err(format!("the sweep config is over {} KiB", MAX_CONFIG >> 10));
    }
    let (mut flow, mut deepest) = (0usize, 0usize);
    for ch in text.chars() {
        match ch {
            '[' | '{' => flow += 1,
            ']' | '}' => flow = flow.saturating_sub(1),
            _ => {}
        }
        deepest = deepest.max(flow);
    }
    let indent = text.lines().map(|l| l.len() - l.trim_start().len()).max().unwrap_or(0);
    if deepest > MAX_NEST || indent > 4 * MAX_NEST {
        return Err("the sweep config is nested too deeply".into());
    }
    // the loader expands aliases by copying (exponential in nested anchors):
    // refuse them before loading
    let mut events = yaml_rust2::parser::Parser::new_from_str(text);
    loop {
        match events.next_token() {
            Ok((yaml_rust2::parser::Event::StreamEnd, _)) => break,
            Ok((yaml_rust2::parser::Event::Alias(_), _)) => return Err("YAML aliases are not supported in a sweep config".into()),
            Ok(_) => {}
            Err(e) => return Err(format!("the sweep config is not YAML: {e}")),
        }
    }
    let docs = yaml_rust2::YamlLoader::load_from_str(text).map_err(|e| format!("the sweep config is not YAML: {e}"))?;
    let doc = docs.into_iter().next().ok_or("the sweep config is empty")?;
    to_json(&doc, 0)
}

fn to_json(y: &yaml_rust2::Yaml, depth: usize) -> Result<Value, String> {
    use yaml_rust2::Yaml;
    if depth > 2 * MAX_NEST {
        return Err("the sweep config is nested too deeply".into());
    }
    Ok(match y {
        Yaml::Real(s) => s.parse::<f64>().ok().and_then(|f| serde_json::Number::from_f64(f).map(Value::Number)).unwrap_or_else(|| json!(s)),
        Yaml::Integer(i) => json!(i),
        Yaml::String(s) => json!(s),
        Yaml::Boolean(b) => json!(b),
        Yaml::Null => Value::Null,
        Yaml::Array(a) => Value::Array(a.iter().map(|x| to_json(x, depth + 1)).collect::<Result<_, _>>()?),
        Yaml::Hash(h) => {
            let mut m = Map::new();
            for (k, v) in h {
                let k = match k {
                    Yaml::String(s) | Yaml::Real(s) => s.clone(),
                    Yaml::Integer(i) => i.to_string(),
                    Yaml::Boolean(b) => b.to_string(),
                    _ => return Err("a sweep config key must be a scalar".into()),
                };
                m.insert(k, to_json(v, depth + 1)?);
            }
            Value::Object(m)
        }
        Yaml::Alias(_) | Yaml::BadValue => return Err("YAML aliases are not supported in a sweep config".into()),
    })
}

/// One parameter leaf: its path and spec.
fn leaves(params: &Map<String, Value>, prefix: &[String], out: &mut Vec<(Vec<String>, Value)>) -> Result<(), String> {
    for (k, spec) in params {
        let mut path = prefix.to_vec();
        path.push(k.clone());
        let Some(o) = spec.as_object() else { return Err(format!("parameter {:?}: a parameter is a mapping (value, values, distribution, parameters)", path.join("."))) };
        match o.get("parameters").and_then(Value::as_object) {
            Some(inner) => leaves(inner, &path, out)?,
            None => out.push((path, spec.clone())),
        }
    }
    Ok(())
}

/// The checked search: method, the parameter leaves, the warnings, the run cap.
pub struct Search {
    pub method: String,
    leaves: Vec<(Vec<String>, Value)>,
    pub warnings: Vec<String>,
    pub cap: usize,
}

pub fn search_of(cfg: &Value) -> Result<Search, String> {
    let method = cfg.get("method").and_then(Value::as_str).unwrap_or("").to_string();
    let mut warnings = vec![];
    if !matches!(method.as_str(), "grid" | "random" | "bayes") {
        return Err(format!("sweep method {method:?}: this server runs grid, random and bayes (as random)"));
    }
    if method == "bayes" {
        warnings.push("modgrad-obs runs bayes sweeps as random search".to_string());
    }
    if cfg.get("early_terminate").is_some() {
        warnings.push("modgrad-obs does not apply early_terminate".to_string());
    }
    let params = cfg.get("parameters").and_then(Value::as_object).ok_or("the sweep config needs parameters")?;
    let mut ls = vec![];
    leaves(params, &[], &mut ls)?;
    if ls.is_empty() || ls.len() > 256 {
        return Err("a sweep needs 1..256 parameters".into());
    }
    for (path, spec) in &ls {
        let name = path.join(".");
        let has = |k: &str| spec.get(k).is_some();
        if method == "grid" {
            match spec.get("values") {
                Some(Value::Array(v)) if !v.is_empty() => {}
                Some(_) => return Err(format!("parameter {name:?}: values must be a non-empty list")),
                None if has("value") => {}
                None => return Err(format!("parameter {name:?}: a grid sweep needs value or values for every parameter")),
            }
        } else if !(has("value") || spec.get("values").and_then(Value::as_array).is_some_and(|v| !v.is_empty()) || (has("min") && has("max")) || has("mu") || has("distribution")) {
            return Err(format!("parameter {name:?}: give value, values, min/max or a distribution"));
        }
    }
    let grid = if method == "grid" { ls.iter().map(|(_, s)| s.get("values").and_then(Value::as_array).map_or(1, Vec::len)).try_fold(1usize, |a, n| a.checked_mul(n)) } else { None };
    if method == "grid" && grid.is_none_or(|g| g > MAX_RUNS) {
        return Err(format!("the grid has more than {MAX_RUNS} combinations"));
    }
    let cap = cfg.get("run_cap").and_then(Value::as_u64).map_or(MAX_RUNS, |c| (c as usize).min(MAX_RUNS)).min(grid.unwrap_or(MAX_RUNS));
    Ok(Search { method, leaves: ls, warnings, cap })
}

fn f(spec: &Value, k: &str) -> f64 {
    spec.get(k).and_then(Value::as_f64).unwrap_or(0.0)
}

fn quant(x: f64, spec: &Value) -> f64 {
    let q = spec.get("q").and_then(Value::as_f64).filter(|q| *q > 0.0).unwrap_or(1.0);
    (x / q).round() * q
}

/// A random draw from one parameter spec.
fn draw(spec: &Value) -> Value {
    if let Some(v) = spec.get("value") {
        return v.clone();
    }
    let dist = spec.get("distribution").and_then(Value::as_str).unwrap_or(if spec.get("values").is_some() { "categorical" } else { "uniform" });
    let (lo, hi) = (f(spec, "min"), f(spec, "max"));
    let u = uniform();
    let x = match dist {
        "categorical" | "constant" => {
            let vs = spec.get("values").and_then(Value::as_array).cloned().unwrap_or_default();
            return vs.get((u * vs.len() as f64) as usize % vs.len().max(1)).cloned().unwrap_or(Value::Null);
        }
        "int_uniform" => return json!((lo + (u * (hi - lo + 1.0)).floor()).min(hi) as i64),
        "uniform" => lo + u * (hi - lo),
        "q_uniform" => quant(lo + u * (hi - lo), spec),
        "log_uniform" => (lo + u * (hi - lo)).exp(),
        "q_log_uniform" => quant((lo + u * (hi - lo)).exp(), spec),
        "log_uniform_values" => (lo.max(f64::MIN_POSITIVE).ln() + u * (hi.max(f64::MIN_POSITIVE).ln() - lo.max(f64::MIN_POSITIVE).ln())).exp(),
        "q_log_uniform_values" => quant((lo.max(f64::MIN_POSITIVE).ln() + u * (hi.max(f64::MIN_POSITIVE).ln() - lo.max(f64::MIN_POSITIVE).ln())).exp(), spec),
        "inv_log_uniform" => 1.0 / (lo + u * (hi - lo)).exp(),
        "inv_log_uniform_values" => 1.0 / (lo.max(f64::MIN_POSITIVE).ln() + u * (hi.max(f64::MIN_POSITIVE).ln() - lo.max(f64::MIN_POSITIVE).ln())).exp(),
        "normal" => f(spec, "mu") + spec.get("sigma").and_then(Value::as_f64).unwrap_or(1.0) * normal(),
        "q_normal" => quant(f(spec, "mu") + spec.get("sigma").and_then(Value::as_f64).unwrap_or(1.0) * normal(), spec),
        "log_normal" => (f(spec, "mu") + spec.get("sigma").and_then(Value::as_f64).unwrap_or(1.0) * normal()).exp(),
        "q_log_normal" => quant((f(spec, "mu") + spec.get("sigma").and_then(Value::as_f64).unwrap_or(1.0) * normal()).exp(), spec),
        _ => lo + u * (hi - lo),
    };
    json!(x)
}

/// The parameters of run number `i`: the i-th grid combination (last
/// parameter fastest), or a random draw.
fn params(s: &Search, i: usize) -> Map<String, Value> {
    let mut flat: Vec<(Vec<String>, Value)> = Vec::with_capacity(s.leaves.len());
    if s.method == "grid" {
        let mut rest = i;
        for (path, spec) in s.leaves.iter().rev() {
            let v = match spec.get("values").and_then(Value::as_array) {
                Some(vs) => {
                    let v = vs[rest % vs.len()].clone();
                    rest /= vs.len();
                    v
                }
                None => spec.get("value").cloned().unwrap_or(Value::Null),
            };
            flat.push((path.clone(), v));
        }
        flat.reverse();
    } else {
        flat = s.leaves.iter().map(|(p, spec)| (p.clone(), draw(spec))).collect();
    }
    // nested parameters become nested values
    let mut out = Map::new();
    for (path, v) in flat {
        let mut m = &mut out;
        for k in &path[..path.len() - 1] {
            m = m.entry(k.clone()).or_insert_with(|| json!({})).as_object_mut().expect("object");
        }
        m.insert(path[path.len() - 1].clone(), v);
    }
    out
}

// ------------------------------------------------------------- storage

fn load(dir: &std::path::Path, id: &str) -> Option<Value> {
    let p = dir.join(format!("{id}.json"));
    let m = std::fs::symlink_metadata(&p).ok()?;
    if !m.is_file() {
        return None;
    }
    serde_json::from_slice(&std::fs::read(p).ok()?).ok()
}

fn save(dir: &std::path::Path, id: &str, v: &Value) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!(".{id}.tmp{}", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec(v).map_err(|e| e.to_string())?).and_then(|_| std::fs::rename(&tmp, dir.join(format!("{id}.json")))).map_err(|e| e.to_string())
}

fn project_info(proj: &str, entity: &str) -> Value {
    json!({ "id": b64id("Project", proj), "name": proj, "entity": { "id": b64id("Entity", entity), "name": entity } })
}

/// `UpsertSweep`: create (no id), or change state / config.
async fn upsert(st: &AppState, c: &Caller, v: &Value) -> R<Value> {
    let proj = scope(c, str_var(v, "projectName"))?;
    let entity = str_var(v, "entityName").filter(|e| !e.is_empty()).unwrap_or(&proj).to_string();
    let dir = sweeps_dir(st, &proj);
    let existing = str_var(v, "id").map(|i| {
        // the id handed out is b64("Sweep:<project>/<id>"); a bare id works too
        let dec = base64::engine::general_purpose::STANDARD.decode(i).ok().and_then(|b| String::from_utf8(b).ok()).and_then(|s| s.strip_prefix("Sweep:").map(String::from));
        dec.unwrap_or_else(|| i.to_string())
    });
    // a sweep's file (config, description, the runs handed out) counts against the project
    let sent = json!({ "config": v.get("config"), "description": v.get("description"), "displayName": v.get("displayName") });
    let n = crate::quota::check_merge("sweep config", &sent).map_err(crate::wandb::quota_err)?;
    st.auth.quota.check(&st.auth, &proj, n as u64, false, 0).map_err(crate::wandb::quota_err)?;
    st.auth.quota.note(&proj, n as u64);
    let config = str_var(v, "config").map(|y| parse_config(y).map(|j| (y.to_string(), j))).transpose().map_err(bad)?;
    let warnings = match &config {
        Some((_, j)) => search_of(j).map_err(bad)?.warnings,
        None => vec![],
    };
    let state = str_var(v, "state").map(str::to_ascii_uppercase);
    if let Some(s) = &state
        && !matches!(s.as_str(), "RUNNING" | "PAUSED" | "CANCELED" | "FINISHED" | "PENDING")
    {
        return Err(bad(format!("sweep state {s:?}")));
    }
    let (desc, display) = (v.get("description").cloned().filter(Value::is_string), v.get("displayName").cloned().filter(Value::is_string));
    let p2 = proj.clone();
    let id = tokio::task::spawn_blocking(move || -> Result<String, axum::response::Response> {
        match existing {
            Some(full) => {
                let id = full.strip_prefix(&format!("{p2}/")).unwrap_or(&full);
                let id = id_of(id).ok_or_else(|| bad("unknown sweep id"))?;
                let lock = sweep_lock(&p2, &id);
                let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
                let mut s = load(&dir, &id).ok_or_else(|| gql_err(StatusCode::NOT_FOUND, "modgrad-obs: no such sweep in this project"))?;
                if let Some(st) = state {
                    s["state"] = json!(st);
                }
                if let Some((yaml, j)) = config {
                    s["config_yaml"] = json!(yaml);
                    s["config"] = j;
                }
                if let Some(d) = desc {
                    s["description"] = d;
                }
                s["updated"] = json!(modgrad_obs::now_unix());
                save(&dir, &id, &s).map_err(bad)?;
                Ok(id)
            }
            None => {
                let (yaml, j) = config.ok_or_else(|| bad("a new sweep needs its config"))?;
                let id = new_id();
                let now = modgrad_obs::now_unix();
                let s = json!({ "id": id, "project": p2, "config_yaml": yaml, "config": j, "state": state.unwrap_or_else(|| "RUNNING".into()),
                    "description": desc, "display_name": display, "created": now, "updated": now, "handed_n": 0, "agents": 0 });
                save(&dir, &id, &s).map_err(bad)?;
                Ok(id)
            }
        }
    })
    .await
    .map_err(|e| bad(e.to_string()))??;
    Ok(json!({ "upsertSweep": { "sweep": { "id": b64id("Sweep", &format!("{proj}/{id}")), "name": id, "project": project_info(&proj, &entity) }, "configValidationWarnings": warnings } }))
}

/// An agent id: (project, sweep, n), checked against the token on use.
fn agent_id(proj: &str, sweep: &str, n: u64) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json!(["agent", proj, sweep, n]).to_string())
}

fn agent_of(c: &Caller, id: Option<&str>) -> R<(String, String)> {
    let badid = || gql_err(StatusCode::NOT_FOUND, "modgrad-obs: unknown agent");
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(id.filter(|i| i.len() <= 4096).ok_or_else(badid)?).map_err(|_| badid())?;
    let v: Vec<Value> = serde_json::from_slice(&raw).map_err(|_| badid())?;
    let (Some("agent"), Some(proj), Some(sweep)) = (v.first().and_then(Value::as_str), v.get(1).and_then(Value::as_str), v.get(2).and_then(Value::as_str)) else { return Err(badid()) };
    let proj = scope(c, Some(proj))?;
    Ok((proj, id_of(sweep).ok_or_else(badid)?))
}

async fn create_agent(st: &AppState, c: &Caller, v: &Value) -> R<Value> {
    let proj = scope(c, str_var(v, "projectName"))?;
    let sweep = id_of(str_var(v, "sweep").unwrap_or("")).ok_or_else(|| bad("CreateAgent needs the sweep id"))?;
    let dir = sweeps_dir(st, &proj);
    let s2 = sweep.clone();
    let p2 = proj.clone();
    let n = tokio::task::spawn_blocking(move || -> Result<u64, axum::response::Response> {
        let lock = sweep_lock(&p2, &s2);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut s = load(&dir, &s2).ok_or_else(|| gql_err(StatusCode::NOT_FOUND, "modgrad-obs: no such sweep in this project"))?;
        let n = s["agents"].as_u64().unwrap_or(0) + 1;
        s["agents"] = json!(n);
        save(&dir, &s2, &s).map_err(bad)?;
        Ok(n)
    })
    .await
    .map_err(|e| bad(e.to_string()))??;
    Ok(json!({ "createAgent": { "agent": { "id": agent_id(&proj, &sweep, n) } } }))
}

/// `Heartbeat`: the agent's next command.
async fn heartbeat(st: &AppState, c: &Caller, v: &Value) -> R<Value> {
    let (proj, sweep) = agent_of(c, str_var(v, "id"))?;
    // runs the agent still has queued or running: nothing new until they end
    let busy = str_var(v, "runState").and_then(|s| crate::bounded::parse_embedded(s, crate::bounded::SMALL_MAX, &crate::bounded::Limits::SMALL).ok()).and_then(|r| r.as_object().map(|m| m.values().any(|x| x.as_bool() == Some(true)))).unwrap_or(false);
    let dir = sweeps_dir(st, &proj);
    let cmds = tokio::task::spawn_blocking(move || -> Result<Vec<Value>, axum::response::Response> {
        let lock = sweep_lock(&proj, &sweep);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut s = load(&dir, &sweep).ok_or_else(|| gql_err(StatusCode::NOT_FOUND, "modgrad-obs: the sweep is gone"))?;
        let state = s["state"].as_str().unwrap_or("RUNNING").to_string();
        if matches!(state.as_str(), "CANCELED" | "FINISHED") {
            return Ok(vec![json!({ "type": "exit" })]);
        }
        if busy || state != "RUNNING" {
            return Ok(vec![]);
        }
        let search = search_of(&s["config"]).map_err(bad)?;
        let handed = handed_count(&s);
        if handed >= search.cap {
            s["state"] = json!("FINISHED");
            save(&dir, &sweep, &s).map_err(bad)?;
            return Ok(vec![json!({ "type": "exit" })]);
        }
        let p = params(&search, handed);
        let run_id = new_id();
        // the run first (append-only), then the counter that says it was handed out
        {
            use std::io::Write;
            let line = json!({ "run": run_id, "i": handed, "at": modgrad_obs::now_unix() }).to_string() + "\n";
            std::fs::OpenOptions::new().create(true).append(true).open(dir.join(format!("{sweep}.handed.jsonl"))).and_then(|mut f| f.write_all(line.as_bytes())).map_err(|e| bad(e.to_string()))?;
        }
        s["handed_n"] = json!(handed + 1);
        s["updated"] = json!(modgrad_obs::now_unix());
        save(&dir, &sweep, &s).map_err(bad)?;
        let args: Map<String, Value> = p.into_iter().map(|(k, v)| (k, json!({ "value": v }))).collect();
        Ok(vec![json!({ "type": "run", "run_id": run_id, "args": args, "id": format!("{sweep}-{handed}") })])
    })
    .await
    .map_err(|e| bad(e.to_string()))??;
    Ok(json!({ "agentHeartbeat": { "agent": { "id": str_var(v, "id") }, "commands": Value::Array(cmds).to_string() } }))
}

/// `project { sweep(sweepName) { ... runs } }`.
async fn sweep_query(st: &AppState, c: &Caller, v: &Value) -> R<Value> {
    let proj = scope(c, str_var(v, "project"))?;
    let Some(sweep) = str_var(v, "sweep").or_else(|| str_var(v, "name")).and_then(id_of) else { return Err(bad("the query needs the sweep id")) };
    let dir = sweeps_dir(st, &proj);
    let s2 = sweep.clone();
    let Some((s, handed)) = tokio::task::spawn_blocking(move || load(&dir, &s2).map(|s| { let h = handed_runs(&dir, &s2, &s); (s, h) })).await.ok().flatten() else {
        return Ok(json!({ "project": { "sweep": null } }));
    };
    // the sweep's runs: the runs it handed out that exist (and still carry its id);
    // only those are read, not every run of the project
    let snap = st.read.snapshot();
    let picks: Vec<(String, PathBuf, bool)> = handed.iter().rev().filter_map(|r| { let id = format!("{proj}/{r}"); snap.runs.get(&id).map(|rc| (id, rc.dir.clone(), rc.finished)) }).take(MAX_LIST).collect();
    let sw = sweep.clone();
    let infos = tokio::task::spawn_blocking(move || picks.iter().map(|(id, d, f)| load_info(id, d, *f)).filter(|i| i.extra.get("sweep_id").and_then(Value::as_str) == Some(sw.as_str())).collect::<Vec<_>>()).await.unwrap_or_default();
    let edges: Vec<Value> = infos
        .iter()
        .map(|i| {
            let state = match (i.finished, i.exit_code) {
                (true, Some(c)) if c != 0 => "failed",
                (true, _) => "finished",
                _ => "running",
            };
            json!({ "node": { "id": b64id("Run", &i.id), "name": i.name, "state": state, "config": crate::wandb::wrap_config(&i.config), "exitcode": i.exit_code,
                "heartbeatAt": iso(i.end.unwrap_or(i.start)), "shouldStop": false, "failed": state == "failed", "stopped": false, "running": state == "running",
                "summaryMetrics": Value::Object(i.summary.clone()).to_string(), "sampledHistory": [] } })
        })
        .collect();
    let method = s["config"]["method"].clone();
    Ok(json!({ "project": { "id": b64id("Project", &proj), "internalId": project_int(&proj).to_string(), "name": proj, "sweep": {
        "id": b64id("Sweep", &format!("{proj}/{sweep}")), "name": sweep, "displayName": s["display_name"], "method": method, "state": s["state"],
        "description": s["description"], "config": s["config_yaml"], "createdAt": iso(s["created"].as_f64().unwrap_or(0.0)),
        "heartbeatAt": iso(s["updated"].as_f64().unwrap_or(0.0)), "updatedAt": iso(s["updated"].as_f64().unwrap_or(0.0)),
        "earlyStopJobRunning": false, "bestLoss": null, "controller": null, "scheduler": null, "runCount": edges.len(), "runCountExpected": null,
        "runs": { "edges": edges, "pageInfo": { "endCursor": null, "hasNextPage": false } },
    } } }))
}

/// The sweep operations; `None` = not one of them.
pub(crate) async fn dispatch(st: &AppState, c: &Caller, op: &str, v: &Value) -> Option<R<Value>> {
    Some(match op {
        "UpsertSweep" => upsert(st, c, v).await,
        "CreateAgent" => create_agent(st, c, v).await,
        "Heartbeat" => heartbeat(st, c, v).await,
        "SweepWithRuns" | "GetSweepState" | "Sweep" | "GetSweep" | "GetSweepLegacy" => sweep_query(st, c, v).await,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRID: &str = "method: grid\nmetric:\n  goal: minimize\n  name: loss\nparameters:\n  bs:\n    value: 16\n  lr:\n    values:\n    - 0.1\n    - 0.01\n    - 0.001\n";

    #[test]
    fn grid_runs_every_combination() {
        let s = search_of(&parse_config(GRID).unwrap()).unwrap();
        assert_eq!(s.cap, 3);
        let lrs: Vec<Value> = (0..3).map(|i| params(&s, i)["lr"].clone()).collect();
        assert_eq!(lrs, vec![json!(0.1), json!(0.01), json!(0.001)]);
        assert_eq!(params(&s, 0)["bs"], 16);
        let two = parse_config("method: grid\nparameters:\n  a: {values: [1, 2]}\n  opt:\n    parameters:\n      lr: {values: [0.1, 0.2, 0.3]}\nrun_cap: 4\n").unwrap();
        let s = search_of(&two).unwrap();
        assert_eq!(s.cap, 4, "run_cap below the grid size");
        let all: Vec<Value> = (0..6).map(|i| json!(params(&s, i))).collect();
        assert_eq!(all[0], json!({"a": 1, "opt": {"lr": 0.1}}));
        assert_eq!(all[5], json!({"a": 2, "opt": {"lr": 0.3}}));
    }

    #[test]
    fn random_draws_stay_in_range() {
        let c = parse_config("method: random\nparameters:\n  lr: {distribution: log_uniform_values, min: 0.0001, max: 0.1}\n  n: {distribution: int_uniform, min: 1, max: 3}\n  c: {values: [a, b]}\n").unwrap();
        let s = search_of(&c).unwrap();
        for i in 0..200 {
            let p = params(&s, i);
            let lr = p["lr"].as_f64().unwrap();
            assert!((0.0001..=0.1).contains(&lr), "{lr}");
            assert!((1..=3).contains(&p["n"].as_i64().unwrap()));
            assert!(p["c"] == "a" || p["c"] == "b");
        }
        assert!(search_of(&parse_config("method: bayes\nparameters:\n  x: {min: 0.0, max: 1.0}\n").unwrap()).unwrap().warnings[0].contains("random"));
    }

    #[test]
    fn bad_configs_are_refused() {
        for bad in [
            "method: hyperband\nparameters:\n  x: {value: 1}\n",
            "method: grid\nparameters:\n  x: {min: 0, max: 1}\n",
            "method: grid\nparameters:\n  x: {values: []}\n",
            "method: grid\n",
            "method: random\nparameters:\n  x: 3\n",
        ] {
            assert!(parse_config(bad).and_then(|c| search_of(&c).map(|_| ())).is_err(), "{bad}");
        }
        // a grid too large, nesting too deep, too big, aliases
        let huge: String = (0..8).map(|i| format!("  p{i}: {{values: [1,2,3,4,5,6,7,8,9,10]}}\n")).collect();
        assert!(search_of(&parse_config(&format!("method: grid\nparameters:\n{huge}")).unwrap()).is_err());
        assert!(parse_config(&format!("a: {}{}", "[".repeat(100), "]".repeat(100))).is_err());
        assert!(parse_config(&"x".repeat(MAX_CONFIG + 1)).is_err());
        assert!(parse_config("a: &x [1, 2]\nb: *x\n").is_err());
        let bomb: String = (0..20).map(|i| if i == 0 { "l0: &l0 [x, x, x, x, x, x, x, x]\n".to_string() } else { format!("l{i}: &l{i} [*l{p}, *l{p}, *l{p}, *l{p}, *l{p}, *l{p}, *l{p}, *l{p}]\n", p = i - 1) }).collect();
        assert!(parse_config(&bomb).is_err(), "an alias bomb is refused before expansion");
        assert_eq!(id_of("ent/proj/abc123"), Some("abc123".into()));
        assert_eq!(id_of("../x"), Some("x".into()), "only the last segment is an id");
        assert_eq!((id_of(".."), id_of("a b"), id_of("")), (None, None, None));
    }
}
