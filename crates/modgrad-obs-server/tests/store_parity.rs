//! The browser's `RunStore` (modgrad-obs-store), fed the bytes of the raw
//! routes in random chunk sizes, holds the columns the server's history
//! endpoint returns, the array records of its arrays endpoint, and the
//! events of its events endpoint.

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use modgrad_obs_server::auth::{Auth, AuthConfig};
use modgrad_obs_server::http::{AppState, router};
use modgrad_obs_server::{IngestConfig, open};
use modgrad_obs_store::{GAP, Ingest, RunStore, Stream};
use serde_json::{Value, json};
use tower::ServiceExt;

fn app(tag: &str) -> Router {
    let root = std::env::temp_dir().join(format!("obs-parity-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (ingest, read) = open(&root, IngestConfig::default()).unwrap();
    let auth = Auth::open(&root, AuthConfig { dev: true, ..Default::default() }).unwrap();
    router(AppState::new(ingest, read, Some(root), auth))
}

async fn call(app: &Router, method: &str, uri: &str, body: &str) -> (StatusCode, Vec<u8>) {
    let r = app.clone().oneshot(Request::builder().method(method).uri(uri).header("host", "obs.test").body(Body::from(body.to_string())).unwrap()).await.unwrap();
    let code = r.status();
    (code, to_bytes(r.into_body(), 64 << 20).await.unwrap().to_vec())
}

async fn json_of(app: &Router, uri: &str) -> Value {
    let (code, body) = call(app, "GET", uri, "").await;
    assert_eq!(code, StatusCode::OK, "{uri}");
    serde_json::from_slice(&body).unwrap()
}

struct Lcg(u64);
impl Lcg {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) % n
    }
}

fn feed(store: &mut RunStore, stream: Stream, bytes: &[u8], rng: &mut Lcg, max_chunk: u64) {
    let mut at = 0;
    while at < bytes.len() {
        let n = (1 + rng.below(max_chunk) as usize).min(bytes.len() - at);
        assert_eq!(store.ingest(stream, at as u64, &bytes[at..at + n]), Ingest::Ok { next: (at + n) as u64 });
        at += n;
    }
}

#[tokio::test]
async fn store_columns_equal_the_history_endpoint() {
    let app = app("hist");
    let mut rng = Lcg(7);
    let keys = ["loss", "acc", "lr", "grad/norm", "sparse", "nan"];
    // rows in batches: sparse keys, null (NaN), a repeated step, steps out of order
    for batch in 0..8u64 {
        let mut rows = Vec::new();
        for i in 0..60u64 {
            let n = batch * 60 + i;
            let step = match rng.below(12) {
                0 if n > 4 => n - 4,
                1 if n > 0 => n - 1,
                _ => n,
            };
            let mut row = json!({ "step": step });
            for (j, k) in keys.iter().enumerate() {
                if (j == 4 && rng.below(15) != 0) || rng.below(5) == 0 {
                    continue;
                }
                row[k] = if *k == "nan" && rng.below(3) == 0 { Value::Null } else { json!(rng.below(100000) as f64 / 997.0 - 20.0) };
            }
            rows.push(row);
        }
        let events: Vec<Value> = (0..3).map(|e| json!(format!("event {batch}.{e}"))).collect();
        let (code, body) = call(&app, "POST", "/api/v1/runs/px/r/log", &json!({ "rows": rows, "events": events }).to_string()).await;
        assert_eq!(code, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    }
    for s in 0..6u64 {
        let w = json!({"tensor": {"shape": [2, 2], "data": [s as f64, 1.0, 2.0, 3.5]}});
        let g = json!({"histogram": {"counts": [1.0, 2.0, s as f64], "edges": [0.0, 1.0, 2.0, 3.0]}});
        let (code, body) = call(&app, "POST", "/api/v1/runs/px/r/log", &json!({"step": 1000 + s, "w": w, "g": g}).to_string()).await;
        assert_eq!(code, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    }

    let hist = json_of(&app, "/api/v1/runs/px/r/history").await;
    let raw = |s: &'static str| {
        let app = app.clone();
        async move { call(&app, "GET", &format!("/api/v1/runs/px/r/raw/{s}"), "").await.1 }
    };
    let (metrics, events, arrays) = (raw("metrics").await, raw("events").await, raw("arrays").await);

    for max_chunk in [1u64, 37, 500, 1 << 20] {
        let mut store = RunStore::new();
        store.want_keys(keys);
        feed(&mut store, Stream::Metrics, &metrics, &mut rng, max_chunk);
        let want_steps: Vec<u64> = hist["steps"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap()).collect();
        assert_eq!(store.steps(), &want_steps[..], "steps, chunks <= {max_chunk}");
        for (a, b) in store.times().iter().zip(hist["t"].as_array().unwrap()) {
            assert_eq!(Some(*a), b.as_f64());
        }
        for k in keys {
            let col = store.column(k).unwrap();
            let want = hist["columns"][k].as_array().unwrap_or_else(|| panic!("history has {k}"));
            assert_eq!(col.len(), want.len());
            for (i, (x, w)) in col.iter().zip(want).enumerate() {
                match w.as_f64() {
                    Some(w) => assert_eq!(*x, w as f32, "{k}[{i}]"),
                    None => assert!(x.is_nan() || x.to_bits() == GAP.to_bits(), "{k}[{i}] = {x}, history null"),
                }
            }
        }
        // a late key: the replay gives the same column
        let mut late = RunStore::new();
        late.want_keys(["loss"]);
        feed(&mut late, Stream::Metrics, &metrics, &mut rng, max_chunk);
        assert_eq!(late.want_keys(["lr"]), Some(0));
        feed(&mut late, Stream::Metrics, &metrics, &mut rng, max_chunk);
        // (the rows are those carrying a wanted key: compare with a store that wanted both from the start)
        let mut both = RunStore::new();
        both.want_keys(["loss", "lr"]);
        feed(&mut both, Stream::Metrics, &metrics, &mut rng, max_chunk);
        assert_eq!(late.steps(), both.steps());
        for k in ["lr", "loss"] {
            let bits = |s: &RunStore| s.column(k).unwrap().iter().map(|x| x.to_bits()).collect::<Vec<_>>();
            assert_eq!(bits(&late), bits(&both), "{k}");
        }
    }
    // history by one key keeps the rows that carry it
    let one = json_of(&app, "/api/v1/runs/px/r/history?keys=sparse").await;
    let mut s1 = RunStore::new();
    s1.want_keys(["sparse"]);
    feed(&mut s1, Stream::Metrics, &metrics, &mut rng, 90);
    assert_eq!(s1.n_rows(), one["steps"].as_array().unwrap().len());

    // events: the endpoint's (newest 200) are the store's newest
    let ev = json_of(&app, "/api/v1/runs/px/r/events").await;
    let mut store = RunStore::new();
    feed(&mut store, Stream::Events, &events, &mut rng, 50);
    let mine = store.events_last(usize::MAX);
    let theirs = ev.as_array().unwrap();
    assert_eq!(mine.len(), theirs.len());
    for (m, t) in mine.iter().zip(theirs) {
        assert_eq!((m.step, m.text.as_str()), (t["step"].as_u64().unwrap(), t["text"].as_str().unwrap()));
    }

    // arrays: metadata first, then the records of an opened key equal the endpoint's
    let mut store = RunStore::new();
    feed(&mut store, Stream::Arrays, &arrays, &mut rng, 64);
    let ks = store.array_keys();
    let mut seen: Vec<_> = ks.iter().map(|k| (k.key.as_str(), k.kind.as_str(), k.n_steps)).collect();
    seen.sort();
    assert_eq!(seen, vec![("g", "histogram", 6), ("w", "tensor", 6)]);
    assert_eq!(store.want_array_keys(["w", "g"]), Some(0));
    feed(&mut store, Stream::Arrays, &arrays, &mut rng, 64);
    for key in ["w", "g"] {
        let a = json_of(&app, &format!("/api/runs/px%2Fr/arrays/{key}")).await;
        let recs = store.array_records(key).unwrap();
        assert_eq!(recs.len(), a["step"].as_array().unwrap().len());
        for (i, r) in recs.iter().enumerate() {
            assert_eq!(r.step, a["step"][i].as_u64().unwrap());
            assert_eq!(modgrad_obs_format::encode_f32(&r.data), a["b64"][i].as_str().unwrap(), "{key}[{i}]");
            assert_eq!(json!(r.shape), a["shape"][i]);
        }
    }
}

/// Review r14-05: a history written in descending step order, with repeats (the later line wins),
/// gives the store the columns the endpoint returns, and the store takes 300k such rows in
/// seconds, not the minutes the old row-by-row insert needed (19 s for 400k in release).
#[tokio::test]
async fn descending_steps_equal_the_history_endpoint_and_are_fast() {
    let app = app("desc");
    let mut rng = Lcg(11);
    let rows: Vec<Value> = (0..4000u64)
        .map(|i| {
            let step = 4000 - i - if rng.below(7) == 0 { 1 } else { 0 };
            let mut row = json!({ "step": step, "loss": i as f64 });
            if rng.below(3) == 0 {
                row["aux"] = json!(i as f64 * 0.5);
            }
            row
        })
        .collect();
    let (code, body) = call(&app, "POST", "/api/v1/runs/pd/r/log", &json!({ "rows": rows }).to_string()).await;
    assert_eq!(code, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let hist = json_of(&app, "/api/v1/runs/pd/r/history?keys=loss,aux").await;
    let (_, metrics) = call(&app, "GET", "/api/v1/runs/pd/r/raw/metrics", "").await;
    let mut store = RunStore::new();
    store.want_keys(["loss", "aux"]);
    feed(&mut store, Stream::Metrics, &metrics, &mut rng, 4096);
    let want_steps: Vec<u64> = hist["steps"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap()).collect();
    assert_eq!(store.steps(), &want_steps[..]);
    for k in ["loss", "aux"] {
        for (i, (x, w)) in store.column(k).unwrap().iter().zip(hist["columns"][k].as_array().unwrap()).enumerate() {
            match w.as_f64() {
                Some(w) => assert_eq!(*x, w as f32, "{k}[{i}]"),
                None => assert!(x.is_nan() || x.to_bits() == GAP.to_bits(), "{k}[{i}]"),
            }
        }
    }
    // the time bound, on a big descending stream built by hand
    let text: String = (0..300_000u64).map(|i| format!("{{\"step\":{},\"t\":{i},\"loss\":{i}}}\n", 300_000 - i)).collect();
    let mut big = RunStore::new();
    big.want_keys(["loss"]);
    let t0 = std::time::Instant::now();
    feed(&mut big, Stream::Metrics, text.as_bytes(), &mut rng, 1 << 20);
    let took = t0.elapsed();
    assert_eq!(big.n_rows(), 300_000);
    assert!(took.as_secs_f64() < 15.0, "300k descending rows took {took:?}");
}
