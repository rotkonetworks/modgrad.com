//! modgrad-idp-broker: the one process with outbound access to Hugging Face and GitHub
//! (docs/design/obs-external-identity.md §5). Listens on a unix socket for the app's two
//! operations, `begin` and `finish`, and answers with a verified identity or an error. Holds the
//! client secrets (read from files, systemd `LoadCredential` style); keeps no provider token.
//!
//!   modgrad-idp-broker --socket /run/modgrad-idp-broker/sock --app-uids 61184-65519
//!       [--hf-client-id-file F --hf-client-secret-file F] [--github-client-id-file F --github-client-secret-file F]
//!
//! `--app-uids` is the UID (or `lo-hi` range, comma separated) allowed to connect, checked with
//! SO_PEERCRED; default: the broker's own UID. `--hf-issuer`, `--github-authorize`,
//! `--github-token`, `--github-api` override the provider URLs and must be https.

use modgrad_obs_server::broker::{UidSet, bind, serve};
use modgrad_obs_server::idp::{Client, Config, Idp};
use std::sync::Arc;

const USAGE: &str = "usage: modgrad-idp-broker --socket <path> [--app-uids <uid[,lo-hi]>] [--hf-client-id-file F --hf-client-secret-file F] [--github-client-id-file F --github-client-secret-file F] [--hf-issuer URL] [--github-authorize URL] [--github-token URL] [--github-api URL]";

fn die(m: &str) -> ! {
    eprintln!("modgrad-idp-broker: {m}");
    std::process::exit(2);
}

fn secret(path: &str) -> String {
    let s = std::fs::read_to_string(path).unwrap_or_else(|e| die(&format!("{path}: {e}")));
    let s = s.trim().to_string();
    if s.is_empty() {
        die(&format!("{path} is empty"));
    }
    s
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into())).init();
    let args: Vec<String> = std::env::args().collect();
    if args.iter().skip(1).any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return;
    }
    let known = ["--socket", "--app-uids", "--hf-client-id-file", "--hf-client-secret-file", "--github-client-id-file", "--github-client-secret-file", "--hf-issuer", "--github-authorize", "--github-token", "--github-api"];
    let mut i = 1;
    while i < args.len() {
        if !known.contains(&args[i].as_str()) || args.get(i + 1).is_none() {
            die(&format!("unknown or incomplete argument {:?}\n{USAGE}", args[i]));
        }
        i += 2;
    }
    let flag = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1).cloned());
    let pair = |id: &str, sec: &str| match (flag(id), flag(sec)) {
        (Some(i), Some(s)) => Some(Client { id: secret(&i), secret: secret(&s) }),
        (None, None) => None,
        _ => die(&format!("{id} and {sec} go together")),
    };
    let mut cfg = Config { hf: pair("--hf-client-id-file", "--hf-client-secret-file"), github: pair("--github-client-id-file", "--github-client-secret-file"), ..Config::default() };
    for (k, slot) in [("--hf-issuer", &mut cfg.hf_issuer), ("--github-authorize", &mut cfg.github_authorize), ("--github-token", &mut cfg.github_token), ("--github-api", &mut cfg.github_api)] {
        if let Some(u) = flag(k) {
            if !u.starts_with("https://") {
                die(&format!("{k} must be an https URL"));
            }
            *slot = u;
        }
    }
    if cfg.hf.is_none() && cfg.github.is_none() {
        die("no provider has a client id and secret; nothing to serve");
    }
    let allow = match flag("--app-uids") {
        Some(s) => UidSet::parse(&s).unwrap_or_else(|e| die(&format!("--app-uids: {e}"))),
        None => UidSet::current(),
    };
    let socket = flag("--socket").unwrap_or_else(|| die(&format!("--socket is required\n{USAGE}")));
    let idp = Arc::new(Idp::new(cfg));
    let listener = bind(std::path::Path::new(&socket)).unwrap_or_else(|e| die(&format!("{socket}: {e}")));
    use modgrad_obs_server::broker::Providers;
    eprintln!("modgrad-idp-broker: listening on {socket} for uids {:?}; providers: {:?}", allow.0, idp.configured());
    tokio::select! {
        _ = serve(listener, allow, idp) => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}
