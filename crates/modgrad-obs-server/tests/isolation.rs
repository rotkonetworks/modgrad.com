//! Cross-origin isolation (design `obs-client-side.md` §4.3): the app's HTML carries COOP
//! `same-origin` and COEP `require-corp`, its own files COEP and CORP `same-origin` (a worker
//! script must assert COEP itself), and the API answers to other origins' clients as before.

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode};
use modgrad_obs_server::auth::{Auth, AuthConfig};
use modgrad_obs_server::http::{AppState, router};
use modgrad_obs_server::{IngestConfig, open};
use std::path::PathBuf;
use tower::ServiceExt;

fn app(tag: &str) -> Router {
    let base = std::env::temp_dir().join(format!("obs-iso-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (root, web): (PathBuf, PathBuf) = (base.join("store"), base.join("web"));
    std::fs::create_dir_all(web.join("assets")).unwrap();
    std::fs::write(web.join("index.html"), "<!doctype html><title>x</title>").unwrap();
    std::fs::write(web.join("assets/worker.js"), "self.onmessage=()=>{}").unwrap();
    std::fs::write(web.join("assets/store.wasm"), b"\0asm\x01\0\0\0").unwrap();
    let (ingest, read) = open(&root, IngestConfig::default()).unwrap();
    let auth = Auth::open(&root, AuthConfig { dev: true, ..Default::default() }).unwrap();
    router(AppState::new(ingest, read, Some(web), auth))
}

async fn get(app: &Router, uri: &str) -> (StatusCode, HeaderMap) {
    let r = app.clone().oneshot(Request::get(uri).header("host", "obs.test").header("accept", "text/html").body(Body::empty()).unwrap()).await.unwrap();
    let (code, h) = (r.status(), r.headers().clone());
    let _ = to_bytes(r.into_body(), 1 << 20).await;
    (code, h)
}

fn hv(h: &HeaderMap, k: &str) -> Option<String> {
    h.get(k).map(|v| v.to_str().unwrap().to_string())
}

#[tokio::test]
async fn the_app_is_cross_origin_isolated() {
    let app = app("pages");
    // every spelling of the page: / , the routes the sign-in links use, and the file itself
    for uri in ["/", "/login", "/account", "/index.html"] {
        let (code, h) = get(&app, uri).await;
        assert_eq!(code, StatusCode::OK, "{uri}");
        assert_eq!(hv(&h, "cross-origin-opener-policy").as_deref(), Some("same-origin"), "{uri}");
        assert_eq!(hv(&h, "cross-origin-embedder-policy").as_deref(), Some("require-corp"), "{uri}");
        assert!(hv(&h, "content-security-policy").unwrap().contains("default-src 'self'"), "{uri}");
    }
    // workers and wasm: COEP (a worker started from an isolated page must assert it) and CORP
    for uri in ["/assets/worker.js", "/assets/store.wasm"] {
        let (code, h) = get(&app, uri).await;
        assert_eq!(code, StatusCode::OK, "{uri}");
        assert_eq!(hv(&h, "cross-origin-embedder-policy").as_deref(), Some("require-corp"), "{uri}");
        assert_eq!(hv(&h, "cross-origin-resource-policy").as_deref(), Some("same-origin"), "{uri}");
        assert_eq!(hv(&h, "cross-origin-opener-policy"), None, "COOP is for documents: {uri}");
    }
}

#[tokio::test]
async fn the_api_keeps_serving_other_origins() {
    let app = app("api");
    for uri in ["/api/index", "/api/v1/stream?project=none"] {
        let r = app.clone().oneshot(Request::get(uri).header("host", "obs.test").body(Body::empty()).unwrap()).await.unwrap();
        let h = r.headers();
        assert_eq!(hv(h, "cross-origin-resource-policy"), None, "{uri}: no CORP on the API");
        assert_eq!(hv(h, "cross-origin-opener-policy"), None, "{uri}");
        assert_eq!(hv(h, "cross-origin-embedder-policy").as_deref(), Some("require-corp"), "{uri}");
    }
}

#[tokio::test]
async fn the_app_shell_is_not_stored_and_its_assets_are_left_alone() {
    // review r25, R25-01 (defence in depth): the HTML shell carries no-store, so a browser that honours
    // it keeps the page out of the back/forward cache and Back loads it afresh; the hashed assets do not
    let app = app("nostore");
    for uri in ["/", "/login", "/account", "/index.html"] {
        let (code, h) = get(&app, uri).await;
        assert_eq!(code, StatusCode::OK, "{uri}");
        assert_eq!(hv(&h, "cache-control").as_deref(), Some("no-store"), "{uri}");
        assert_eq!(hv(&h, "cross-origin-opener-policy").as_deref(), Some("same-origin"), "isolation is kept: {uri}");
        assert_eq!(hv(&h, "cross-origin-embedder-policy").as_deref(), Some("require-corp"), "{uri}");
    }
    for uri in ["/assets/worker.js", "/assets/store.wasm"] {
        let (code, h) = get(&app, uri).await;
        assert_eq!(code, StatusCode::OK, "{uri}");
        assert_eq!(hv(&h, "cache-control"), None, "{uri}");
    }
}
