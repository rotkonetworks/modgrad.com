//! Hosted MCP endpoint, opt-in with `modgrad-server --mcp`: `POST /mcp`
//! speaks MCP's streamable-HTTP transport (one JSON-RPC message or batch
//! per request, a JSON response; no server-initiated stream) with the same
//! seven tools as `modgrad mcp`.
//!
//! This is for agents that cannot run a local binary. It bends the rule
//! that the server only stores and selects: the tools' analysis (trends,
//! forecasts, spike and seed-noise checks) runs here, on the server's CPU.
//! Prefer `modgrad mcp --url <server>` wherever a local process is possible.
//!
//! The tools reach the store through [`RemoteStore`] pointed at this
//! server's own loopback address with the caller's bearer token, so writes
//! go through the same authenticated ingest path as every other client
//! (the store keeps a single writer) and reads see the same snapshots.

use crate::http::AppState;
use axum::body::Bytes;
use axum::extract::State as AxState;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use modgrad_obs::mcp::Server;
use modgrad_obs::mcp::store::RemoteStore;
use serde_json::{Value, json};

pub async fn post_mcp(AxState(st): AxState<AppState>, peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>, h: HeaderMap, body: Bytes) -> Response {
    let Some(internal) = st.mcp_self.clone() else { return StatusCode::NOT_FOUND.into_response() };
    let token = crate::v1::bearer(&h);
    let public = st.base_url(&h);
    // the tool calls below reach this server over loopback: they carry the caller's address so
    // each agent has its own per-client limits (review r4b: all agents shared 127.0.0.1's)
    let client = crate::portal::client_ip(peer.map(|c| c.0), &h);
    // a few at a time: each holds a blocking thread and its whole answer (review r10); at most
    // two per client, so one client's slow calls cannot hold every slot (review r11)
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);
    static PER_CLIENT: std::sync::Mutex<Option<std::collections::HashMap<String, usize>>> = std::sync::Mutex::new(None);
    struct Held(String);
    impl Drop for Held {
        fn drop(&mut self) {
            let mut g = PER_CLIENT.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(m) = g.as_mut()
                && let Some(n) = m.get_mut(&self.0)
            {
                *n -= 1;
                if *n == 0 {
                    m.remove(&self.0);
                }
            }
        }
    }
    let _mine = {
        let mut g = PER_CLIENT.lock().unwrap_or_else(|e| e.into_inner());
        let n = g.get_or_insert_with(Default::default).entry(client.clone()).or_insert(0);
        if *n >= MCP_PER_CLIENT {
            return (StatusCode::TOO_MANY_REQUESTS, axum::Json(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32000, "message": format!("at most {MCP_PER_CLIENT} MCP requests in flight per client")}}))).into_response();
        }
        *n += 1;
        Held(client.clone())
    };
    // then the body: a reservation of parse memory, a parse under the small MCP limits, and the
    // bytes of the body dropped before the wait for a slot (review r17, R17-02: the body was
    // parsed unbounded before the per-client check and held through a wait of up to 60 s)
    let reserved = match crate::bounded::reserve(body.len(), &MCP_LIMITS).await {
        Ok(r) => r,
        Err(_) => return (StatusCode::SERVICE_UNAVAILABLE, axum::Json(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32000, "message": "busy parsing request bodies; retry after a short backoff"}}))).into_response(),
    };
    let msg: Value = match crate::bounded::parse_limited(&body, &MCP_LIMITS) {
        Ok(v) => v,
        Err(crate::bounded::ParseError::Limit(r)) => return (StatusCode::PAYLOAD_TOO_LARGE, axum::Json(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32600, "message": format!("request too large: {r}")}}))).into_response(),
        Err(e) => {
            let m = match e {
                crate::bounded::ParseError::Syntax(m) => m,
                _ => "not UTF-8".to_string(),
            };
            return (StatusCode::BAD_REQUEST, axum::Json(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("parse error: {m}")}}))).into_response();
        }
    };
    drop(body);
    let Ok(Ok(slot)) = tokio::time::timeout(MCP_TIMEOUT, SLOTS.acquire()).await else { return StatusCode::SERVICE_UNAVAILABLE.into_response() };
    let work = tokio::task::spawn_blocking(move || {
        // the slot and the client's count go with the work, not the response: a request that
        // times out still holds them until its work ends (review r12)
        let (_slot, _mine, _reserved) = (slot, _mine, reserved);
        let server = Server::new(Box::new(RemoteStore::new(&internal, token)));
        // URLs in tool output (board links, the store description) name the
        // loopback address; show the caller the address it used instead
        let mut r = modgrad_obs::net::with_forwarded_for(&client, || server.handle(&msg));
        if let Some(v) = r.as_mut() {
            fix_urls(v, &internal, &public);
        }
        r
    });
    // an answer that takes longer is dropped (the blocking work finishes on its own; its reads
    // are bounded by the read caps)
    let Ok(reply) = tokio::time::timeout(MCP_TIMEOUT, work).await else {
        return (StatusCode::SERVICE_UNAVAILABLE, axum::Json(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32000, "message": "the request took too long; ask for less (fewer runs or keys)"}}))).into_response();
    };
    match reply {
        Ok(Some(v)) => ([(header::CONTENT_TYPE, "application/json")], v.to_string()).into_response(),
        Ok(None) => StatusCode::ACCEPTED.into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

/// Most bytes of one `/mcp` request body (review r13: 32 parallel tokenless 2 MiB bodies held
/// about 0.5 GB while parsed).
pub const MAX_MCP_BODY: usize = 256 << 10;

/// What an MCP message may build (review r17, R17-02).
const MCP_LIMITS: crate::bounded::Limits = crate::bounded::Limits::MCP;

/// MCP requests one client may have in flight.
const MCP_PER_CLIENT: usize = 2;
/// Longest an MCP request may take, waiting for a slot included.
const MCP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// `GET /mcp`: no server-to-client stream is offered (allowed by the spec).
pub async fn get_mcp() -> Response {
    (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "POST")]).into_response()
}

fn fix_urls(v: &mut Value, from: &str, to: &str) {
    match v {
        Value::String(s) if s.contains(from) => *s = s.replace(from, to),
        Value::Array(a) => a.iter_mut().for_each(|x| fix_urls(x, from, to)),
        Value::Object(o) => o.values_mut().for_each(|x| fix_urls(x, from, to)),
        _ => {}
    }
}
