//! `GET /api/v1/trials` and `GET /api/v1/trials/<project>/<slug>`: a task, attempts and checks
//! uploaded as ordinary runs through the public API, then read back (tower `oneshot`, no sockets).

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use modgrad_obs_server::auth::{Auth, AuthConfig, PortalConfig};
use modgrad_obs_server::http::{AppState, router};
use modgrad_obs_server::mail::MemoryMailer;
use modgrad_obs_server::{IngestConfig, open};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const ORIGIN: &str = "http://obs.test";

struct T {
    app: Router,
    mail: MemoryMailer,
}

fn app(tag: &str) -> T {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let root = std::env::temp_dir().join(format!("obs-trials-{tag}-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&root);
    let (ingest, read) = open(&root, IngestConfig::default()).unwrap();
    std::fs::write(root.join("dashboard.html"), "<html>dash</html>").unwrap();
    let auth = Auth::open(&root, AuthConfig::default()).unwrap().with_portal(PortalConfig::default());
    let mail = MemoryMailer::default();
    let st = AppState::new(ingest, read, Some(root.clone()), auth).with_boards(root.join("boards")).with_mailer(Arc::new(mail.clone()));
    T { app: router(st), mail }
}

/// One request; the body is sent as given. Writes carry the app's own Origin, as a browser's would.
async fn send(t: &T, method: &str, uri: &str, cookie: Option<&str>, token: Option<&str>, body: Vec<u8>) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri).header("host", "obs.test").header("content-length", body.len().to_string());
    if method != "GET" {
        b = b.header("origin", ORIGIN);
    }
    if let Some(c) = cookie {
        b = b.header("cookie", format!("mg_session={c}"));
    }
    if let Some(tk) = token {
        b = b.header("authorization", format!("Bearer {tk}"));
    }
    let r = t.app.clone().oneshot(b.body(Body::from(body)).unwrap()).await.unwrap();
    let code = r.status();
    let bytes = to_bytes(r.into_body(), 1 << 26).await.unwrap();
    (code, serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into())))
}

async fn json_call(t: &T, method: &str, uri: &str, cookie: Option<&str>, token: Option<&str>, body: Value) -> (StatusCode, Value) {
    send(t, method, uri, cookie, token, if body.is_null() { Vec::new() } else { body.to_string().into_bytes() }).await
}

async fn signed_in(t: &T, address: &str) -> String {
    let before = t.mail.0.lock().unwrap().len();
    let (c, v) = json_call(t, "POST", "/api/v1/auth/email", None, None, json!({ "email": address })).await;
    assert_eq!(c, StatusCode::ACCEPTED, "{v}");
    let to = address.to_lowercase();
    let mut token = None;
    for _ in 0..300 {
        let found = t.mail.0.lock().unwrap().iter().skip(before).find(|m| m.to == to && m.body.contains("#email=")).cloned();
        if let Some(m) = found {
            let at = m.body.find("#email=").unwrap() + "#email=".len();
            token = Some(m.body[at..].split_whitespace().next().unwrap().to_string());
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let req = Request::builder().method("POST").uri("/api/v1/auth/email/consume").header("host", "obs.test").header("origin", ORIGIN).body(Body::from(json!({ "token": token.expect("a sign-in mail") }).to_string())).unwrap();
    let r = t.app.clone().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let sc = r.headers().get("set-cookie").unwrap().to_str().unwrap().to_string();
    sc.strip_prefix("mg_session=").unwrap().split(';').next().unwrap().to_string()
}

/// An account with a handle and projects `(name, public?)`; returns (cookie, a token per project).
async fn account(t: &T, address: &str, handle: Option<&str>, projects: &[(&str, bool)]) -> (String, Vec<String>) {
    let cookie = signed_in(t, address).await;
    if let Some(h) = handle {
        let (c, v) = json_call(t, "PATCH", "/api/v1/me", Some(&cookie), None, json!({ "handle": h })).await;
        assert_eq!(c, StatusCode::OK, "{v}");
    }
    let mut tokens = Vec::new();
    for (name, public) in projects {
        let vis = if *public { "public" } else { "private" };
        let (c, v) = json_call(t, "POST", "/api/v1/me/projects", Some(&cookie), None, json!({ "name": name, "visibility": vis })).await;
        assert_eq!(c, StatusCode::CREATED, "{v}");
        let (c, v) = json_call(t, "POST", "/api/v1/me/tokens", Some(&cookie), None, json!({ "project": name })).await;
        assert_eq!(c, StatusCode::CREATED, "{v}");
        tokens.push(v["token"].as_str().unwrap().to_string());
    }
    (cookie, tokens)
}

/// A run `<project>/<name>` with meta `trial` and one file.
async fn upload(t: &T, token: &str, project: &str, name: &str, trial: Value, file: &str, bytes: Vec<u8>) {
    let (c, v) = json_call(t, "POST", "/api/v1/runs", None, Some(token), json!({ "name": name, "project": project, "meta": { "trial": trial } })).await;
    assert!(c == StatusCode::CREATED || c == StatusCode::OK, "{v}");
    let (c, v) = send(t, "PUT", &format!("/api/v1/runs/{project}/{name}/files/{file}"), None, Some(token), bytes).await;
    assert!(c.is_success(), "{c} {v}");
}

fn hex(c: char, n: usize) -> String {
    c.to_string().repeat(n)
}

fn task_json(slug: &str) -> Value {
    json!({
        "trial_schema": 1, "kind": "task", "slug": slug, "title": "Example task", "summary": "Raise the score.",
        "metric": { "name": "accuracy", "unit": "%", "higher_better": true },
        "package": {
            "repo": "https://example.org/modgrad", "commit": hex('a', 40), "path": "trials/example",
            "surface": ["program/src/lib.rs"], "sealed": [ { "path": "harness/src/lib.rs", "sha256": hex('b', 64) } ]
        },
        "budget": { "wall_seconds": 120, "max_params": 2000000 },
        "protocol": { "dev_seeds": [1, 2, 3], "hidden_seeds": 3, "min_effect": 1.0, "se_multiple": 2.0 },
        "baseline": { "dev_scores": [83.1, 84.0, 83.5], "rows_digest": format!("sha256:{}", hex('c', 64)) },
        "verifiers": ["carol-ver"], "created_unix": 0
    })
}

fn attempt_json(task: &str, title: &str, scores: [f64; 3]) -> Value {
    json!({
        "trial_schema": 1, "kind": "attempt", "task": task, "parent": "baseline",
        "title": title, "rationale": "because", "predicted_gain": 2.0,
        "source": { "repo": "https://example.org/fork", "commit": hex('d', 40) },
        "patch_sha256": hex('e', 64),
        "dev": { "scores": scores, "parent_scores": [83.1, 84.0, 83.5], "rows_digest": format!("sha256:{}", hex('f', 64)) },
        "created_unix": 0
    })
}

fn check_json(task: &str, attempt: &str, verdict: &str, scores: [f64; 3]) -> Value {
    json!({
        "trial_schema": 1, "kind": "check", "task": task, "attempt": attempt,
        "surface_ok": true, "sealed_ok": true, "budget_ok": true, "dev_digest_match": true,
        "hidden": { "scores": scores, "parent_scores": [83.4, 83.8, 83.3] },
        "verdict": verdict, "notes": "", "created_unix": 0
    })
}

fn bytes(v: &Value) -> Vec<u8> {
    v.to_string().into_bytes()
}

#[tokio::test]
async fn trials_index_and_routes() {
    let t = app("main");
    let (ada_cookie, ada_tok) = account(&t, "ada@example.org", Some("ada-lab"), &[("task-lab", true), ("task-priv", false)]).await;
    let (_bob, bob_tok) = account(&t, "bob@example.org", Some("bob-play"), &[("play-lab", true), ("play-priv", false)]).await;
    let (_carol, carol_tok) = account(&t, "carol@example.org", Some("carol-ver"), &[("ver-lab", true)]).await;
    let (_dave, dave_tok) = account(&t, "dave@example.org", Some("dave-x"), &[("dave-lab", true)]).await;
    // a public project whose owner has no handle
    let (_erin, erin_tok) = account(&t, "erin@example.org", None, &[("erin-lab", true)]).await;
    let task_id = "task-lab/example";
    let get = |uri: &'static str| {
        let t = &t;
        async move { json_call(t, "GET", uri, None, None, Value::Null).await }
    };

    // (no request before the uploads: the index is cached for 60 s)

    // the task, and a private one (same slug under another project) that must not show
    upload(&t, &ada_tok[0], "task-lab", "task.example", json!({ "kind": "task" }), "task.json", bytes(&task_json("example"))).await;
    upload(&t, &ada_tok[1], "task-priv", "task.hidden", json!({ "kind": "task" }), "task.json", bytes(&task_json("hidden"))).await;
    // a task whose run name does not carry its slug
    upload(&t, &ada_tok[0], "task-lab", "task.other", json!({ "kind": "task" }), "task.json", bytes(&task_json("not-other"))).await;
    // a task in an unowned (anonymous) project
    let (c, anon) = send(&t, "POST", "/api/v1/projects", None, None, Vec::new()).await;
    assert_eq!(c, StatusCode::CREATED, "{anon}");
    let (anon_name, anon_tok) = (anon["project"].as_str().unwrap().to_string(), anon["token"].as_str().unwrap().to_string());
    upload(&t, &anon_tok, &anon_name, "task.anon", json!({ "kind": "task" }), "task.json", bytes(&task_json("anon"))).await;

    // attempt 1 (will hold), attempt 2 (will fail)
    let a1 = "play-lab/attempt.example.1";
    let a2 = "play-lab/attempt.example.2";
    upload(&t, &bob_tok[0], "play-lab", "attempt.example.1", json!({ "kind": "attempt", "task": task_id }), "attempt.json", bytes(&attempt_json(task_id, "Wider layer", [85.0, 86.1, 85.4]))).await;
    upload(&t, &bob_tok[0], "play-lab", "attempt.example.2", json!({ "kind": "attempt", "task": task_id }), "attempt.json", bytes(&attempt_json(task_id, "Longer schedule", [84.0, 84.1, 83.2]))).await;
    // skipped: malformed json, a file over 64 KiB, a run name that is not an attempt's, a slug that is not the task's,
    // meta that names another task than the file, a wrong number of dev scores, an unknown field, a private project
    upload(&t, &bob_tok[0], "play-lab", "attempt.example.3", json!({ "kind": "attempt", "task": task_id }), "attempt.json", b"{ not json".to_vec()).await;
    let mut big = attempt_json(task_id, "Huge", [85.0, 86.1, 85.4]);
    big["rationale"] = json!("x".repeat(70_000));
    upload(&t, &bob_tok[0], "play-lab", "attempt.example.4", json!({ "kind": "attempt", "task": task_id }), "attempt.json", bytes(&big)).await;
    upload(&t, &bob_tok[0], "play-lab", "notes.example.5", json!({ "kind": "attempt", "task": task_id }), "attempt.json", bytes(&attempt_json(task_id, "Wrong name", [85.0, 86.1, 85.4]))).await;
    upload(&t, &bob_tok[0], "play-lab", "attempt.wrong.6", json!({ "kind": "attempt", "task": task_id }), "attempt.json", bytes(&attempt_json(task_id, "Wrong slug", [85.0, 86.1, 85.4]))).await;
    upload(&t, &bob_tok[0], "play-lab", "attempt.example.7", json!({ "kind": "attempt", "task": "task-lab/other" }), "attempt.json", bytes(&attempt_json(task_id, "Meta differs", [85.0, 86.1, 85.4]))).await;
    let mut short = attempt_json(task_id, "Two scores", [85.0, 86.1, 85.4]);
    short["dev"]["scores"] = json!([85.0, 86.1]);
    short["dev"]["parent_scores"] = json!([83.1, 84.0]);
    upload(&t, &bob_tok[0], "play-lab", "attempt.example.8", json!({ "kind": "attempt", "task": task_id }), "attempt.json", bytes(&short)).await;
    let mut extra = attempt_json(task_id, "Extra field", [85.0, 86.1, 85.4]);
    extra["secret"] = json!("x");
    upload(&t, &bob_tok[0], "play-lab", "attempt.example.9", json!({ "kind": "attempt", "task": task_id }), "attempt.json", bytes(&extra)).await;
    upload(&t, &bob_tok[1], "play-priv", "attempt.example.1", json!({ "kind": "attempt", "task": task_id }), "attempt.json", bytes(&attempt_json(task_id, "Private attempt", [85.0, 86.1, 85.4]))).await;
    // an attempt by an author without a handle
    upload(&t, &erin_tok[0], "erin-lab", "attempt.example.1", json!({ "kind": "attempt", "task": task_id }), "attempt.json", bytes(&attempt_json(task_id, "Nameless", [84.0, 84.2, 84.1]))).await;

    // checks: the listed verifier holds a1 and fails a2; an unlisted author's check on a2 is a replication
    upload(&t, &carol_tok[0], "ver-lab", "check.example.1", json!({ "kind": "check", "task": task_id, "attempt": a1 }), "check.json", bytes(&check_json(task_id, a1, "holds", [85.2, 85.9, 85.1]))).await;
    upload(&t, &carol_tok[0], "ver-lab", "check.example.2", json!({ "kind": "check", "task": task_id, "attempt": a2 }), "check.json", bytes(&check_json(task_id, a2, "fails", [84.0, 84.1, 83.2]))).await;
    upload(&t, &dave_tok[0], "dave-lab", "check.example.3", json!({ "kind": "check", "task": task_id, "attempt": a2 }), "check.json", bytes(&check_json(task_id, a2, "holds", [85.2, 85.9, 85.1]))).await;
    // a check whose hidden score count is wrong, and one on an attempt that is not indexed
    let mut bad = check_json(task_id, a1, "holds", [85.2, 85.9, 85.1]);
    bad["hidden"]["scores"] = json!([85.2, 85.9]);
    bad["hidden"]["parent_scores"] = json!([83.4, 83.8]);
    upload(&t, &carol_tok[0], "ver-lab", "check.example.4", json!({ "kind": "check", "task": task_id, "attempt": a1 }), "check.json", bytes(&bad)).await;
    upload(&t, &carol_tok[0], "ver-lab", "check.example.5", json!({ "kind": "check", "task": task_id, "attempt": "play-lab/attempt.example.3" }), "check.json", bytes(&check_json(task_id, "play-lab/attempt.example.3", "holds", [85.2, 85.9, 85.1]))).await;

    // ---- the list
    let (c, raw_list) = get("/api/v1/trials").await;
    assert_eq!(c, StatusCode::OK, "{raw_list}");
    let tasks = raw_list["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 1, "{raw_list}");
    let t0 = &tasks[0];
    assert_eq!((t0["id"].as_str(), t0["title"].as_str(), t0["author"].as_str()), (Some(task_id), Some("Example task"), Some("ada-lab")));
    assert_eq!(t0["metric"], json!({ "name": "accuracy", "unit": "%", "higher_better": true }));
    assert_eq!((t0["attempts"].as_u64(), t0["accepted"].as_u64()), (Some(3), Some(1)), "a1, a2 and the nameless one; a1 accepted");
    assert_eq!(t0["baseline_score"].as_f64(), Some(83.533333333));
    assert_eq!(t0["frontier_score"].as_f64(), Some(85.4), "mean of the deciding check's hidden scores");
    assert!(t0["last_unix"].as_f64().unwrap() > 1.0e9);
    assert_eq!(raw_list["truncated"], false);
    let text = raw_list.to_string();
    for leak in ["task-priv", "hidden", "Private attempt", anon_name.as_str(), "acct_"] {
        assert!(!text.contains(leak), "{leak} in {text}");
    }

    // ---- the detail
    let (c, d) = get("/api/v1/trials/task-lab/example").await;
    assert_eq!(c, StatusCode::OK, "{d}");
    assert_eq!(d["task"], task_json("example"), "the record as uploaded");
    assert_eq!(d["author"], "ada-lab");
    assert_eq!(d["frontier"], json!([a1]));
    assert_eq!(d["truncated"], false);
    let atts = d["attempts"].as_array().unwrap();
    let runs: Vec<&str> = atts.iter().map(|a| a["run"].as_str().unwrap()).collect();
    assert_eq!(runs, [a1, a2, "erin-lab/attempt.example.1"], "{d}");
    let (x1, x2, x3) = (&atts[0], &atts[1], &atts[2]);
    assert_eq!((x1["status"].as_str(), x2["status"].as_str(), x3["status"].as_str()), (Some("accepted"), Some("rejected"), Some("open")));
    assert_eq!((x1["author"].as_str(), x3["author"].is_null()), (Some("bob-play"), true));
    assert_eq!(x1["attempt"], attempt_json(task_id, "Wider layer", [85.0, 86.1, 85.4]));
    // dev: diffs 1.9, 2.1, 1.9 -> gain 1.966666667, s.e. 0.066666667
    assert_eq!(x1["dev"], json!({ "gain": 1.966666667, "se": 0.066666667 }));
    let c1 = x1["checks"].as_array().unwrap();
    assert_eq!(c1.len(), 1);
    assert_eq!((c1[0]["run"].as_str(), c1[0]["author"].as_str(), c1[0]["listed"].as_bool()), (Some("ver-lab/check.example.1"), Some("carol-ver"), Some(true)));
    assert_eq!(c1[0]["hidden"], json!({ "gain": 1.9, "se": 0.1 }));
    assert_eq!(c1[0]["check"], check_json(task_id, a1, "holds", [85.2, 85.9, 85.1]));
    // a2: the listed verifier's `fails` decides; dave's `holds` is a replication
    let c2 = x2["checks"].as_array().unwrap();
    let by: Vec<(&str, bool, &str)> = c2.iter().map(|c| (c["author"].as_str().unwrap(), c["listed"].as_bool().unwrap(), c["check"]["verdict"].as_str().unwrap())).collect();
    assert_eq!(by, [("carol-ver", true, "fails"), ("dave-x", false, "holds")]);
    assert_eq!(c2[0]["hidden"], json!({ "gain": 0.266666667, "se": 0.202758751 }));
    assert!(x3["checks"].as_array().unwrap().is_empty());
    let text = d.to_string();
    for leak in ["task-priv", "Private attempt", "Huge", "Wrong name", "Wrong slug", "Meta differs", "Two scores", "Extra field", "attempt.example.3", "attempt.example.4"] {
        assert!(!text.contains(leak), "{leak} in {text}");
    }
    // the exact bodies, for the record
    println!("LIST {raw_list}");
    println!("DETAIL {d}");

    // ---- 404s: unknown, private, unowned, a name that is not a task id
    for uri in ["/api/v1/trials/task-lab/nope", "/api/v1/trials/task-priv/hidden", "/api/v1/trials/nope/example", &format!("/api/v1/trials/{anon_name}/anon"), "/api/v1/trials/task-lab/other", "/api/v1/trials/play-lab/example"] {
        let (c, v) = json_call(&t, "GET", uri, None, None, Value::Null).await;
        assert_eq!(c, StatusCode::NOT_FOUND, "{uri}: {v}");
    }
    // private and unknown answer alike
    let a = json_call(&t, "GET", "/api/v1/trials/task-priv/hidden", None, None, Value::Null).await;
    let b = json_call(&t, "GET", "/api/v1/trials/task-priv/nothing", None, None, Value::Null).await;
    assert_eq!(a, b);
    // no credential is read: the owner's cookie sees the same list
    let (_, mine) = json_call(&t, "GET", "/api/v1/trials", Some(&ada_cookie), None, Value::Null).await;
    assert_eq!(mine, raw_list);

    // headers as Explore's: readable by the landing page's origin, never cached by a browser
    let r = t.app.clone().oneshot(Request::get("/api/v1/trials").header("host", "obs.test").header("origin", "https://modgrad.com").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(r.headers().get("access-control-allow-origin").unwrap(), "https://modgrad.com");
    assert_eq!(r.headers().get("cache-control").unwrap(), "no-store");
    assert_eq!(r.headers().get("content-type").unwrap(), "application/json");

    // an owner who makes the task's project private takes it out at once (the cache is cleared)
    let (c, v) = json_call(&t, "PATCH", "/api/v1/me/projects/task-lab", Some(&ada_cookie), None, json!({ "visibility": "private" })).await;
    assert_eq!(c, StatusCode::OK, "{v}");
    assert_eq!(get("/api/v1/trials/task-lab/example").await.0, StatusCode::NOT_FOUND);
    assert_eq!(get("/api/v1/trials").await.1["tasks"], json!([]));
}

/// Three attempts in a chain and a rival: the frontier follows the accepted parents, the rival
/// that held on the same parent later is accepted but off the frontier; a disputed attempt
/// does not advance it.
#[tokio::test]
async fn frontier_follows_accepted_parents() {
    let t = app("chain");
    let (_a, ada) = account(&t, "ada@example.org", Some("ada-lab"), &[("task-lab", true)]).await;
    let (_b, bob) = account(&t, "bob@example.org", Some("bob-play"), &[("play-lab", true)]).await;
    let (_c, carol) = account(&t, "carol@example.org", Some("carol-ver"), &[("ver-lab", true)]).await;
    let (_d, dora) = account(&t, "dora@example.org", Some("dora-ver"), &[("dora-lab", true)]).await;
    let id = "task-lab/chain";
    let mut task = task_json("chain");
    task["verifiers"] = json!(["carol-ver", "dora-ver"]);
    upload(&t, &ada[0], "task-lab", "task.chain", json!({ "kind": "task" }), "task.json", bytes(&task)).await;
    let run = |n: u32| format!("play-lab/attempt.chain.{n}");
    for (n, parent) in [(1, "baseline".to_string()), (2, run(1)), (3, "baseline".to_string()), (4, run(2)), (5, run(4))] {
        let mut a = attempt_json(id, &format!("step {n}"), [85.0, 86.1, 85.4]);
        a["parent"] = json!(parent);
        upload(&t, &bob[0], "play-lab", &format!("attempt.chain.{n}"), json!({ "kind": "attempt", "task": id }), "attempt.json", bytes(&a)).await;
    }
    let mut k = 0;
    // 1, 2 and 3 hold (carol); 4 holds for carol and fails for dora (disputed); 5 has no check
    for (n, who, verdict) in [(1, "carol", "holds"), (3, "carol", "holds"), (2, "carol", "holds"), (4, "carol", "holds"), (4, "dora", "fails")] {
        k += 1;
        let (tok, project) = if who == "carol" { (&carol[0], "ver-lab") } else { (&dora[0], "dora-lab") };
        let a = run(n);
        upload(&t, tok, project, &format!("check.chain.{k}"), json!({ "kind": "check", "task": id, "attempt": a }), "check.json", bytes(&check_json(id, &a, verdict, [85.2, 85.9, 85.1]))).await;
        // the server orders by when it saw a record
        tokio::time::sleep(Duration::from_millis(1100)).await;
    }
    let (c, d) = json_call(&t, "GET", "/api/v1/trials/task-lab/chain", None, None, Value::Null).await;
    assert_eq!(c, StatusCode::OK, "{d}");
    let status: Vec<&str> = d["attempts"].as_array().unwrap().iter().map(|a| a["status"].as_str().unwrap()).collect();
    assert_eq!(status, ["accepted", "accepted", "accepted", "disputed", "open"]);
    assert_eq!(d["frontier"], json!([run(1), run(2)]), "3 held on the baseline later than 1: superseded; 4 is disputed");
    let (_, l) = json_call(&t, "GET", "/api/v1/trials", None, None, Value::Null).await;
    assert_eq!((l["tasks"][0]["attempts"].as_u64(), l["tasks"][0]["accepted"].as_u64()), (Some(5), Some(3)));
}

fn weights_attempt(task: &str, parent: &str, parent_hash: &str, content_hash: &str, format: &str) -> Value {
    let mut a = attempt_json(task, "Weight change", [85.0, 86.1, 85.4]);
    a["trial_schema"] = json!(2);
    a["parent"] = json!(parent);
    a.as_object_mut().unwrap().remove("patch_sha256");
    a["weights"] = json!({
        "format": format, "parent_content_hash": parent_hash, "content_hash": content_hash,
        "artifacts": [ { "name": "weights.safetensors", "sha256": hex('9', 64), "size_bytes": 1024 } ]
    });
    a
}

/// Schema 2: weight attempts are accepted when the task opts in and the lineage matches, schema-1
/// records with weights and malformed ones are skipped, and a weight attempt's check counts only
/// with `content_ok: true`.
#[tokio::test]
async fn weight_attempts_schema_2() {
    let t = app("weights");
    let (_a, ada) = account(&t, "ada@example.org", Some("ada-lab"), &[("task-lab", true)]).await;
    let (_b, bob) = account(&t, "bob@example.org", Some("bob-play"), &[("play-lab", true)]).await;
    let (_c, carol) = account(&t, "carol@example.org", Some("carol-ver"), &[("ver-lab", true)]).await;
    let id = "task-lab/wts";
    let base = hex('1', 64);
    let mut task = task_json("wts");
    task["trial_schema"] = json!(2);
    task["package"]["weights"] = json!({ "base_content_hash": base, "formats": ["lora", "sparse-diff"], "frozen": ["embed."] });
    upload(&t, &ada[0], "task-lab", "task.wts", json!({ "kind": "task" }), "task.json", bytes(&task)).await;
    // a schema-1 task with weights is skipped
    let mut old = task.clone();
    old["trial_schema"] = json!(1);
    old["slug"] = json!("old");
    upload(&t, &ada[0], "task-lab", "task.old", json!({ "kind": "task" }), "task.json", bytes(&old)).await;

    let up = |n: u32, a: Value| {
        let (t, tok) = (&t, &bob[0]);
        async move { upload(t, tok, "play-lab", &format!("attempt.wts.{n}"), json!({ "kind": "attempt", "task": id }), "attempt.json", bytes(&a)).await }
    };
    let run = |n: u32| format!("play-lab/attempt.wts.{n}");
    up(1, weights_attempt(id, "baseline", &base, &hex('2', 64), "lora")).await; // ok, content_ok true -> accepted
    up(2, weights_attempt(id, "baseline", &base, &hex('3', 64), "sparse-diff")).await; // ok, check lacks content_ok -> rejected
    up(3, weights_attempt(id, "baseline", &base, &hex('4', 64), "lora")).await; // ok, content_ok false -> rejected
    up(4, weights_attempt(id, &run(1), &hex('2', 64), &hex('5', 64), "lora")).await; // chained, open
    // skipped
    let mut s1 = weights_attempt(id, "baseline", &base, &hex('6', 64), "lora");
    s1["trial_schema"] = json!(1);
    up(5, s1).await; // schema 1 with weights
    let mut both = weights_attempt(id, "baseline", &base, &hex('6', 64), "lora");
    both["patch_sha256"] = json!(hex('e', 64));
    up(6, both).await; // both
    let mut neither = weights_attempt(id, "baseline", &base, &hex('6', 64), "lora");
    neither.as_object_mut().unwrap().remove("weights");
    up(7, neither).await; // neither
    up(8, weights_attempt(id, "baseline", &base, &hex('6', 64), "dense-diff")).await; // format not offered
    up(9, weights_attempt(id, "baseline", &hex('7', 64), &hex('6', 64), "lora")).await; // wrong base hash
    up(10, weights_attempt(id, &run(1), &base, &hex('6', 64), "lora")).await; // does not continue its parent's hash
    // a patch attempt (schema 2) on the same task is fine
    let mut patch = attempt_json(id, "Patch", [85.0, 86.1, 85.4]);
    patch["trial_schema"] = json!(2);
    up(11, patch).await;

    let ck = |n: u32, attempt: &str, content_ok: Option<bool>| {
        let mut c = check_json(id, attempt, "holds", [85.2, 85.9, 85.1]);
        c["trial_schema"] = json!(2);
        if let Some(v) = content_ok {
            c["content_ok"] = json!(v);
        }
        (n, c)
    };
    for (n, attempt, ok) in [(1, run(1), Some(true)), (2, run(2), None), (3, run(3), Some(false)), (4, run(11), None)] {
        let (n, c) = ck(n, &attempt, ok);
        upload(&t, &carol[0], "ver-lab", &format!("check.wts.{n}"), json!({ "kind": "check", "task": id, "attempt": attempt }), "check.json", bytes(&c)).await;
    }

    let (c, d) = json_call(&t, "GET", "/api/v1/trials/task-lab/wts", None, None, Value::Null).await;
    assert_eq!(c, StatusCode::OK, "{d}");
    let got: Vec<(String, String)> = d["attempts"].as_array().unwrap().iter().map(|a| (a["run"].as_str().unwrap().to_string(), a["status"].as_str().unwrap().to_string())).collect();
    let want: Vec<(String, &str)> = vec![(run(1), "accepted"), (run(2), "rejected"), (run(3), "rejected"), (run(4), "open"), (run(11), "accepted")];
    assert_eq!(got, want.iter().map(|(r, s)| (r.clone(), s.to_string())).collect::<Vec<_>>(), "{d}");
    // a schema-2 patch attempt's check needs no content_ok
    assert_eq!(d["attempts"][4]["attempt"]["trial_schema"], 2);
    assert_eq!(d["attempts"][0]["attempt"]["weights"]["format"], "lora");
    assert!(d["attempts"][0]["attempt"].get("patch_sha256").is_none());
    assert_eq!(d["task"]["package"]["weights"]["formats"], json!(["lora", "sparse-diff"]));
    let (_, l) = json_call(&t, "GET", "/api/v1/trials", None, None, Value::Null).await;
    assert_eq!(l["tasks"].as_array().unwrap().len(), 1, "the schema-1 task with weights is skipped: {l}");
}

/// G3: siblings on the frontier step's parent are marked tied or not by the band; the step itself,
/// attempts without a deciding check and attempts on other parents get null.
#[tokio::test]
async fn tie_band_marks_siblings() {
    let t = app("tie");
    let (_a, ada) = account(&t, "ada@example.org", Some("ada-lab"), &[("task-lab", true)]).await;
    let (_b, bob) = account(&t, "bob@example.org", Some("bob-play"), &[("play-lab", true)]).await;
    let (_c, carol) = account(&t, "carol@example.org", Some("carol-ver"), &[("ver-lab", true)]).await;
    let id = "task-lab/tie";
    upload(&t, &ada[0], "task-lab", "task.tie", json!({ "kind": "task" }), "task.json", bytes(&task_json("tie"))).await;
    let run = |n: u32| format!("play-lab/attempt.tie.{n}");
    for (n, parent) in [(1, "baseline".to_string()), (2, "baseline".into()), (3, "baseline".into()), (4, "baseline".into()), (5, run(1))] {
        let mut a = attempt_json(id, &format!("a{n}"), [85.0, 86.1, 85.4]);
        a["parent"] = json!(parent);
        upload(&t, &bob[0], "play-lab", &format!("attempt.tie.{n}"), json!({ "kind": "attempt", "task": id }), "attempt.json", bytes(&a)).await;
    }
    // hidden parent scores are [83.4, 83.8, 83.3]
    // 1: diffs 2.2, 1.8, 2.0 -> gain 2.0, se 0.1155 (the frontier step, first holding check)
    // 2: diffs 1.9, 1.5, 1.7 -> gain 1.7, se 0.1155: 0.3 <= 1.96 * 0.1633 = 0.320 -> tied
    // 3: diffs 1.6, 1.4, 1.5 -> gain 1.5, se 0.0577: 0.5 > 1.96 * 0.1291 = 0.253 -> not tied
    // 4: no check -> null
    for (k, n, d) in [(1, 1, [2.2, 1.8, 2.0]), (2, 2, [1.9, 1.5, 1.7]), (3, 3, [1.6, 1.4, 1.5])] {
        let s = [83.4 + d[0], 83.8 + d[1], 83.3 + d[2]];
        let a = run(n);
        upload(&t, &carol[0], "ver-lab", &format!("check.tie.{k}"), json!({ "kind": "check", "task": id, "attempt": a }), "check.json", bytes(&check_json(id, &a, "holds", s))).await;
        tokio::time::sleep(Duration::from_millis(1100)).await;
    }
    let (c, d) = json_call(&t, "GET", "/api/v1/trials/task-lab/tie", None, None, Value::Null).await;
    assert_eq!(c, StatusCode::OK, "{d}");
    assert_eq!(d["frontier"], json!([run(1)]));
    let tie: Vec<&Value> = d["attempts"].as_array().unwrap().iter().map(|a| &a["tied_with_frontier_step"]).collect();
    assert_eq!(tie, [&Value::Null, &json!(true), &json!(false), &Value::Null, &Value::Null], "{d}");
}
