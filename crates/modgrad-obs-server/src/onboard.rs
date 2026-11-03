//! The first thing someone with only this server's URL reads:
//! `/llms.txt` and `/docs/quickstart.txt` (the quickstart, plain text),
//! `/docs` (the same for people, HTML), `/skill.md` (a Claude Code skill)
//! and `/pipe.py` (a stdlib streaming pipe). Texts live in
//! [`modgrad_obs::onboard`]; this module fills in the URL the client used
//! ([`AppState::base_url`], so a path prefix such as `/app` is kept).

use crate::http::AppState;
use axum::Router;
use axum::extract::State as AxState;
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use modgrad_obs::onboard::{MCP_SKILL_MD, PIPE_PY, SKILL_MD, render};

const TEXT: &str = "text/plain; charset=utf-8";

/// True unless the client asked for HTML: browsers navigating send
/// `Accept: text/html,…`; curl sends `*/*`, agents' fetchers often
/// `text/plain` or `text/markdown`, and some send nothing.
pub fn wants_text(h: &HeaderMap) -> bool {
    !h.get_all(header::ACCEPT).iter().filter_map(|v| v.to_str().ok()).any(|v| v.contains("text/html") || v.contains("application/xhtml"))
}

/// `Link: <base>/llms.txt; rel="help"` (and `Vary: Accept`), for `/`.
pub fn add_help_link(r: &mut Response, base: &str) {
    if let Ok(v) = HeaderValue::from_str(&format!("<{base}/llms.txt>; rel=\"help\"; type=\"text/plain\"")) {
        r.headers_mut().insert(header::LINK, v);
    }
    r.headers_mut().insert(header::VARY, HeaderValue::from_static("Accept"));
}

/// The quickstart for a request with headers `h`.
pub fn quickstart(st: &AppState, h: &HeaderMap) -> Response {
    let base = st.base_url(h);
    let mut r = ([(header::CONTENT_TYPE, TEXT)], modgrad_obs::onboard::quickstart(&base, st.auth.anon_projects())).into_response();
    add_help_link(&mut r, &base);
    r
}

async fn llms(AxState(st): AxState<AppState>, h: HeaderMap) -> Response {
    quickstart(&st, &h)
}

async fn skill(AxState(st): AxState<AppState>, h: HeaderMap) -> Response {
    ([(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], render(SKILL_MD, &st.base_url(&h))).into_response()
}

async fn mcp_skill(AxState(st): AxState<AppState>, h: HeaderMap) -> Response {
    ([(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], render(MCP_SKILL_MD, &st.base_url(&h))).into_response()
}

async fn pipe(AxState(st): AxState<AppState>, h: HeaderMap) -> Response {
    ([(header::CONTENT_TYPE, TEXT)], render(PIPE_PY, &st.base_url(&h))).into_response()
}

pub(crate) fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// `/docs`: the quickstart for people, in the dashboard's colours; text
/// clients get the plain quickstart.
async fn docs(AxState(st): AxState<AppState>, h: HeaderMap) -> Response {
    if wants_text(&h) {
        return quickstart(&st, &h);
    }
    let base = st.base_url(&h);
    let b = esc(&base);
    let body = esc(&modgrad_obs::onboard::quickstart(&base, st.auth.anon_projects()));
    let page = format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>modgrad quickstart</title>
<link rel="help" type="text/plain" href="{b}/llms.txt">
<style>
:root,[data-theme="light"]{{--bg:#f6f1e7;--panel:#f9f5ec;--ink:#1d1b18;--muted:#6b655a;--rule:#ddd4c2;--accent:#cf3a24;color-scheme:light}}
@media (prefers-color-scheme: dark){{:root:not([data-theme="light"]){{--bg:#171512;--panel:#1b1915;--ink:#ebe5d8;--muted:#a59d8d;--rule:#34302a;--accent:#ff6b4a;color-scheme:dark}}}}
:root[data-theme="dark"]{{--bg:#171512;--panel:#1b1915;--ink:#ebe5d8;--muted:#a59d8d;--rule:#34302a;--accent:#ff6b4a;color-scheme:dark}}
body{{margin:0;background:var(--bg);color:var(--ink);font:15px/1.5 system-ui,-apple-system,"Segoe UI",sans-serif}}
main{{max-width:960px;margin:0 auto;padding:24px 16px}}
h1{{font-size:18px;margin:0 0 4px}} p{{color:var(--muted);margin:0 0 16px}}
a{{color:var(--accent)}}
pre{{background:var(--panel);border:1px solid var(--rule);padding:16px;overflow-x:auto;font:13px/1.45 ui-monospace,"DejaVu Sans Mono",Menlo,Consolas,monospace;white-space:pre}}
nav a{{margin-right:16px}}
</style></head>
<body><main>
<h1>modgrad quickstart</h1>
<p>Send training metrics from any script to this server and watch them live. The same text is at <a href="{b}/llms.txt">{b}/llms.txt</a> for coding agents.</p>
<nav><a href="{b}/">Dashboard</a><a href="{b}/#new">New project</a><a href="{b}/api/v1">API reference</a><a href="{b}/skill.md">Agent skill</a><a href="{b}/skills/mcp.md">MCP skill</a><a href="{b}/pipe.py">pipe.py</a></nav>
<pre>{body}</pre>
</main></body></html>
"#
    );
    let mut r = ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], page).into_response();
    add_help_link(&mut r, &base);
    r
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/llms.txt", get(llms))
        .route("/docs/quickstart.txt", get(llms))
        .route("/docs", get(docs))
        .route("/docs/", get(docs))
        .route("/skill.md", get(skill))
        .route("/skills/mcp.md", get(mcp_skill))
        .route("/pipe.py", get(pipe))
}
