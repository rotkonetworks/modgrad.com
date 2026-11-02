//! The identity broker against a fake Hugging Face / GitHub (docs/design/obs-external-identity.md
//! §4.2, §4.5, §5): what it asks for, what it verifies, what it refuses, and who may talk to it.

mod common;
use common::fake_idp::{self, Fake, approve};
use modgrad_obs_server::auth::Issuer;
use modgrad_obs_server::broker::{self, Client, Providers, UidSet};
use modgrad_obs_server::idp::Idp;
use std::sync::Arc;

const REDIRECT: &str = "https://app.example.test/auth/ext/hf/callback";

fn sock(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("obs-broker-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_file(&d);
    d
}

fn sock_of(c: &Client) -> std::path::PathBuf {
    c.path().to_path_buf()
}

/// A broker on a fresh socket serving `allow`, and a client for it.
fn broker_for(fake: &Fake, tag: &str, allow: UidSet) -> (Client, tokio::task::JoinHandle<()>) {
    let path = sock(tag);
    let l = broker::bind(&path).unwrap();
    let h = tokio::spawn(broker::serve(l, allow, Arc::new(Idp::new(fake.idp_config()))));
    (Client::same_user(path), h)
}

async fn go(fake: &Fake, tag: &str) -> (Client, tokio::task::JoinHandle<()>) {
    let _ = fake;
    broker_for(fake, tag, UidSet::current())
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(f).await.unwrap()
}

/// begin, approve at the fake, return (code, begun).
async fn start(c: &Client, p: Issuer, redirect: &str) -> (std::collections::HashMap<String, String>, modgrad_obs_server::broker::Begun) {
    let b = c.begin(p, redirect).await.unwrap();
    let url = b.url.clone();
    (blocking(move || approve(&url)).await, b)
}

#[tokio::test]
async fn huggingface_flow_asks_for_the_minimum_and_verifies_the_id_token() {
    let f = fake_idp::start().await;
    let (c, _h) = go(&f, "hf").await;
    assert_eq!(c.providers().await.unwrap(), vec![Issuer::HuggingFace, Issuer::GitHub]);
    let (cb, b) = start(&c, Issuer::HuggingFace, REDIRECT).await;
    // what was asked: authorisation code + PKCE S256 + nonce, `openid profile` and no other scope
    let q = f.seen.lock().unwrap().authorize_requests.last().cloned().unwrap();
    assert_eq!(q["scope"], "openid profile");
    assert_eq!((q["code_challenge_method"].as_str(), q["response_type"].as_str(), q["redirect_uri"].as_str()), ("S256", "code", REDIRECT));
    assert_eq!(q["state"], b.state);
    assert_eq!(q["nonce"], b.nonce);
    assert!(!q["code_challenge"].contains(&b.verifier), "the challenge is the hash, not the verifier");
    assert_eq!(cb["state"], b.state);
    let id = c.finish(Issuer::HuggingFace, REDIRECT, &cb["code"], &b.verifier, &b.nonce, None).await.unwrap();
    assert_eq!((id.issuer, id.subject.as_str(), id.display.as_deref()), (Issuer::HuggingFace, "hf-sub-1", Some("alice")));
    // discovery came from the provider's document, not from constants
    assert!(f.seen.lock().unwrap().discovery_calls >= 1);
}

#[tokio::test]
async fn github_subject_is_the_numeric_id_not_the_login() {
    let f = fake_idp::start().await;
    let (c, _h) = go(&f, "gh").await;
    let (cb, b) = start(&c, Issuer::GitHub, "https://app.example.test/auth/ext/github/callback").await;
    let q = f.seen.lock().unwrap().authorize_requests.last().cloned().unwrap();
    assert!(!q.contains_key("scope"), "GitHub is asked for no scope");
    let id = c.finish(Issuer::GitHub, "https://app.example.test/auth/ext/github/callback", &cb["code"], &b.verifier, &b.nonce, None).await.unwrap();
    assert_eq!((id.issuer, id.subject.as_str(), id.display.as_deref()), (Issuer::GitHub, "4242", Some("alice-gh")));
    // renamed: same subject
    f.set(|k| k.gh_login = "someone-else".into());
    let (cb, b) = start(&c, Issuer::GitHub, "https://app.example.test/auth/ext/github/callback").await;
    let id = c.finish(Issuer::GitHub, "https://app.example.test/auth/ext/github/callback", &cb["code"], &b.verifier, &b.nonce, None).await.unwrap();
    assert_eq!((id.subject.as_str(), id.display.as_deref()), ("4242", Some("someone-else")));
}

#[tokio::test]
async fn pkce_code_and_redirect_are_bound() {
    let f = fake_idp::start().await;
    let (c, _h) = go(&f, "pkce").await;
    let (cb, b) = start(&c, Issuer::HuggingFace, REDIRECT).await;
    // another flow's verifier does not redeem this code
    let (_, other) = start(&c, Issuer::HuggingFace, REDIRECT).await;
    assert!(c.finish(Issuer::HuggingFace, REDIRECT, &cb["code"], &other.verifier, &b.nonce, None).await.is_err());
    // a used code is dead
    let (cb, b) = start(&c, Issuer::HuggingFace, REDIRECT).await;
    c.finish(Issuer::HuggingFace, REDIRECT, &cb["code"], &b.verifier, &b.nonce, None).await.unwrap();
    assert!(c.finish(Issuer::HuggingFace, REDIRECT, &cb["code"], &b.verifier, &b.nonce, None).await.is_err(), "codes are single use");
    // a different redirect URI than the one authorised
    let (cb, b) = start(&c, Issuer::HuggingFace, REDIRECT).await;
    assert!(c.finish(Issuer::HuggingFace, "https://evil.example/cb", &cb["code"], &b.verifier, &b.nonce, None).await.is_err());
}

#[tokio::test]
async fn id_token_is_checked_nonce_audience_issuer_expiry_signature() {
    let f = fake_idp::start().await;
    let (c, _h) = go(&f, "jwt").await;
    let run = |c: &Client| {
        let c = c.clone();
        async move {
            let (cb, b) = start(&c, Issuer::HuggingFace, REDIRECT).await;
            c.finish(Issuer::HuggingFace, REDIRECT, &cb["code"], &b.verifier, &b.nonce, None).await
        }
    };
    assert!(run(&c).await.is_ok());
    f.set(|k| k.token_nonce = Some("another-flows-nonce".into()));
    assert!(run(&c).await.unwrap_err().contains("nonce"));
    f.set(|k| *k = Default::default());
    f.set(|k| k.token_aud = Some("someone-elses-client".into()));
    assert!(run(&c).await.unwrap_err().contains("another client"));
    f.set(|k| *k = Default::default());
    f.set(|k| k.token_iss = Some("https://evil.example".into()));
    assert!(run(&c).await.unwrap_err().contains("another issuer"));
    f.set(|k| *k = Default::default());
    f.set(|k| k.token_exp_offset = -3600);
    assert!(run(&c).await.unwrap_err().contains("expired"));
    f.set(|k| *k = Default::default());
    f.set(|k| k.wrong_key = true);
    assert!(run(&c).await.unwrap_err().contains("signature"));
    f.set(|k| *k = Default::default());
    assert!(run(&c).await.is_ok(), "and the clean token still passes");
}

#[test]
fn only_rs256_tokens_are_accepted() {
    use base64::Engine;
    let b = |v: serde_json::Value| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v.to_string());
    let jwks = serde_json::json!({ "keys": [] });
    for alg in ["none", "HS256", "RS512"] {
        let t = format!("{}.{}.", b(serde_json::json!({ "alg": alg, "kid": "k" })), b(serde_json::json!({ "sub": "x" })));
        assert!(modgrad_obs_server::idp::verify_id_token(&t, &jwks, "i", "c", "n", 0).unwrap_err().contains("RS256"), "{alg}");
    }
}

#[tokio::test]
async fn mix_up_defence_checks_iss() {
    let f = fake_idp::start().await;
    let (c, _h) = go(&f, "iss").await;
    let (cb, b) = start(&c, Issuer::HuggingFace, REDIRECT).await;
    assert!(c.finish(Issuer::HuggingFace, REDIRECT, &cb["code"], &b.verifier, &b.nonce, Some("https://evil.example")).await.is_err(), "an iss that is not ours is refused");
    let (cb, b) = start(&c, Issuer::HuggingFace, REDIRECT).await;
    let base = f.base.clone();
    assert!(c.finish(Issuer::HuggingFace, REDIRECT, &cb["code"], &b.verifier, &b.nonce, Some(&base)).await.is_ok(), "ours is fine");
}

#[tokio::test]
async fn a_provider_without_a_secret_is_not_offered() {
    let f = fake_idp::start().await;
    let mut cfg = f.idp_config();
    cfg.github = None;
    let idp = Idp::new(cfg);
    assert_eq!(idp.configured(), vec![Issuer::HuggingFace]);
    assert!(idp.begin(Issuer::GitHub, REDIRECT).is_err());
}

#[tokio::test]
async fn the_peer_uid_is_checked_on_both_ends() {
    let f = fake_idp::start().await;
    let me = unsafe { libc::geteuid() };
    // the broker serves another uid only: this process is refused (the connection is dropped unread)
    let (c, _h) = broker_for(&f, "peer-a", UidSet(vec![(me + 1, me + 1)]));
    assert!(c.providers().await.is_err());
    // a range that contains us is served
    let (c, _h) = broker_for(&f, "peer-b", UidSet::parse(&format!("{}-{}", me.saturating_sub(1), me + 5)).unwrap());
    assert!(c.providers().await.is_ok());
    // the app side: a socket answering from a uid that is not the broker's is not trusted
    let (served, _h2) = broker_for(&f, "peer-c", UidSet::current());
    let squatted = Client::new(sock_of(&served), me + 1);
    assert!(squatted.providers().await.unwrap_err().contains("not the broker's"));
    assert!(UidSet::parse("5-1").is_err() && UidSet::parse("x").is_err());
}

#[tokio::test]
async fn garbage_and_oversize_lines_are_refused() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let f = fake_idp::start().await;
    let path = sock("junk");
    let l = broker::bind(&path).unwrap();
    let _h = tokio::spawn(broker::serve(l, UidSet::current(), Arc::new(Idp::new(f.idp_config()))));
    for payload in [b"not json\n".to_vec(), vec![b'a'; 40_000]] {
        let payload: Vec<u8> = payload;
        let mut s = tokio::net::UnixStream::connect(&path).await.unwrap();
        let _ = s.write_all(&payload).await;
        let mut out = String::new();
        let _ = s.read_to_string(&mut out).await;
        // an oversize line may be answered or just dropped (the peer closes with bytes unread)
        assert!(out.contains("\"ok\":false") || (payload.len() > 16_384 && out.is_empty()), "{out:?}");
    }
}

#[tokio::test]
async fn the_binary_reads_secrets_from_files_and_refuses_plain_http() {
    let dir = std::env::temp_dir().join(format!("obs-broker-bin-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (f, v) in [("hf-id", "i1\n"), ("hf-secret", "s1\n"), ("gh-id", "i2"), ("gh-secret", "s2")] {
        std::fs::write(dir.join(f), v).unwrap();
    }
    let bin = env!("CARGO_BIN_EXE_modgrad-idp-broker");
    let sk = dir.join("sock");
    let a = |s: &str| dir.join(s).to_string_lossy().to_string();
    let mut child = std::process::Command::new(bin)
        .args(["--socket", &sk.to_string_lossy(), "--hf-client-id-file", &a("hf-id"), "--hf-client-secret-file", &a("hf-secret"), "--github-client-id-file", &a("gh-id"), "--github-client-secret-file", &a("gh-secret")])
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let c = Client::same_user(&sk);
    let mut got = Err("never up".to_string());
    for _ in 0..100 {
        got = c.providers().await;
        if got.is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(got.unwrap(), vec![Issuer::HuggingFace, Issuer::GitHub]);
    let st = std::process::Command::new(bin).args(["--socket", &a("s2"), "--hf-client-id-file", &a("hf-id"), "--hf-client-secret-file", &a("hf-secret"), "--hf-issuer", "http://x.example"]).stderr(std::process::Stdio::null()).status().unwrap();
    assert!(!st.success(), "a plain http provider URL is refused");
    let st = std::process::Command::new(bin).args(["--socket", &a("s3")]).stderr(std::process::Stdio::null()).status().unwrap();
    assert!(!st.success(), "no provider, nothing to serve");
}

// ---------------------------------------------------------------- review r20

#[tokio::test]
async fn idle_connections_do_not_block_a_real_request() {
    // R20-03: a connection takes a worker only once it has sent its line; before, 20 that sent
    // nothing held all 16 for the 25 s call deadline and sign-in stopped
    use tokio::io::AsyncReadExt;
    let f = fake_idp::start().await;
    let (c, _h) = go(&f, "idle").await;
    let mut idle = Vec::new();
    for _ in 0..(broker::WORKERS + 4) {
        idle.push(tokio::net::UnixStream::connect(sock_of(&c)).await.unwrap());
    }
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let t0 = std::time::Instant::now();
    let got = tokio::time::timeout(std::time::Duration::from_secs(1), c.providers()).await;
    assert_eq!(got.expect("answered while the idle connections wait").unwrap(), vec![Issuer::HuggingFace, Issuer::GitHub]);
    assert!(t0.elapsed() < std::time::Duration::from_secs(1));
    // and a connection that sends nothing is closed after the read deadline, unanswered
    let mut out = Vec::new();
    let n = tokio::time::timeout(broker::READ_DEADLINE + std::time::Duration::from_secs(2), idle[0].read_to_end(&mut out)).await;
    assert!(matches!(n, Ok(Ok(0))), "{n:?} {out:?}");
}

/// begin + approve + finish for Hugging Face.
async fn hf_round(c: &Client) -> Result<modgrad_obs_server::auth::VerifiedIdentity, String> {
    let (cb, b) = start(c, Issuer::HuggingFace, REDIRECT).await;
    c.finish(Issuer::HuggingFace, REDIRECT, &cb["code"], &b.verifier, &b.nonce, None).await
}

#[tokio::test]
async fn a_rotated_key_is_fetched_once_and_unknown_keys_are_rate_limited() {
    // R20-06: the JWKS was cached for an hour with no re-read, so a key rotation broke sign-in for up to an hour
    let f = fake_idp::start().await;
    let (c, _h) = go(&f, "rotate").await;
    assert!(hf_round(&c).await.is_ok());
    let jwks = || f.seen.lock().unwrap().jwks_calls;
    assert_eq!(jwks(), 1);
    // the provider rotates: the first token signed with the new key re-reads the JWKS, once
    f.set(|k| k.rotated_kid = Some("fake-key-2".into()));
    assert!(hf_round(&c).await.is_ok());
    assert_eq!(jwks(), 2);
    assert!(hf_round(&c).await.is_ok());
    assert_eq!(jwks(), 2, "the new key is cached now");
    // a kid nobody published: refused, and no second re-read within the minute
    f.set(|k| k.header_kid = Some("never-published".into()));
    for _ in 0..3 {
        assert!(hf_round(&c).await.unwrap_err().contains("not in the JWKS"));
    }
    assert_eq!(jwks(), 2);
}

#[tokio::test]
async fn discovery_is_fetched_once_for_concurrent_callers_and_failures_are_cached_briefly() {
    // R20-06: discovery held its lock across two 10 s calls and did not remember a failure
    let f = fake_idp::start().await;
    let (c, _h) = go(&f, "disco").await;
    f.set(|k| k.discovery_delay_ms = 300);
    let calls: Vec<_> = (0..6).map(|_| {
        let c = c.clone();
        tokio::spawn(async move { c.begin(Issuer::HuggingFace, REDIRECT).await })
    }).collect();
    for h in calls {
        assert!(h.await.unwrap().is_ok());
    }
    assert_eq!(f.seen.lock().unwrap().discovery_calls, 1, "one fetch, the others waited for it");
    // a provider that is down: the failure is the answer for a few seconds, not one fetch per caller
    let f = fake_idp::start().await;
    let (c, _h) = go(&f, "disco-down").await;
    f.set(|k| k.discovery_down = true);
    for _ in 0..4 {
        assert!(c.begin(Issuer::HuggingFace, REDIRECT).await.is_err());
    }
    assert_eq!(f.seen.lock().unwrap().discovery_calls, 1);
    // GitHub has no discovery: unaffected
    assert!(c.begin(Issuer::GitHub, REDIRECT).await.is_ok());
    // and it is retried once the failure is old
    f.set(|k| k.discovery_down = false);
    tokio::time::sleep(std::time::Duration::from_millis(5200)).await;
    assert!(c.begin(Issuer::HuggingFace, REDIRECT).await.is_ok());
    assert_eq!(f.seen.lock().unwrap().discovery_calls, 2);
}

#[tokio::test]
async fn several_audiences_need_azp_to_be_us() {
    // OIDC Core §3.1.3.7: with more than one audience, `azp` must be this client; an `azp` there is, always
    let f = fake_idp::start().await;
    let (c, _h) = go(&f, "azp").await;
    let us = fake_idp::HF_ID.to_string();
    type Case<'a> = (Option<Vec<String>>, Option<&'a str>, bool);
    let cases: [Case; 8] = [
        (Some(vec![us.clone(), "other-client".into()]), None, false),
        (Some(vec![us.clone(), "other-client".into()]), Some("other-client"), false),
        (Some(vec![us.clone(), "other-client".into()]), Some(fake_idp::HF_ID), true),
        (Some(vec![us.clone()]), Some(fake_idp::HF_ID), true),
        // one audience in a list: `azp` is not needed, but one that is there must be us
        (Some(vec![us.clone()]), None, true),
        (Some(vec![us.clone()]), Some("other-client"), false),
        (None, Some("other-client"), false),
        (None, Some(fake_idp::HF_ID), true),
    ];
    for (list, azp, ok) in cases {
        f.set(|k| {
            k.token_aud_list = list.clone();
            k.token_azp = azp.map(String::from);
        });
        let r = hf_round(&c).await;
        assert_eq!(r.is_ok(), ok, "aud {list:?} azp {azp:?}: {r:?}");
        if !ok {
            assert!(r.unwrap_err().contains("another client"));
        }
    }
}

// ---------------------------------------------------------------- review r21

/// A provider whose calls take as long as asked, and that counts the `finish` calls made.
struct Slow {
    begin: std::time::Duration,
    finish: std::time::Duration,
    finishes: std::sync::atomic::AtomicUsize,
}

impl Providers for Slow {
    fn configured(&self) -> Vec<Issuer> {
        vec![Issuer::HuggingFace, Issuer::GitHub]
    }
    fn begin(&self, _: Issuer, _: &str) -> Result<broker::Begun, String> {
        std::thread::sleep(self.begin);
        Err("slow".into())
    }
    fn finish(&self, provider: Issuer, _: &str, _: &str, _: &str, _: &str, _: Option<&str>) -> Result<modgrad_obs_server::auth::VerifiedIdentity, String> {
        self.finishes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        std::thread::sleep(self.finish);
        Ok(modgrad_obs_server::auth::VerifiedIdentity { issuer: provider, subject: "1".into(), display: None })
    }
}

const BEGIN: &[u8] = b"{\"op\":\"begin\",\"provider\":\"huggingface\",\"redirect_uri\":\"https://app.example.test/auth/ext/hf/callback\"}\n";
const FINISH: &[u8] = b"{\"op\":\"finish\",\"provider\":\"github\",\"redirect_uri\":\"https://app.example.test/auth/ext/github/callback\",\"code\":\"c\",\"verifier\":\"v\",\"nonce\":\"n\"}\n";

/// Connect and send one line, keeping the connection.
async fn send(path: &std::path::Path, line: &[u8]) -> tokio::net::UnixStream {
    use tokio::io::AsyncWriteExt;
    let mut s = tokio::net::UnixStream::connect(path).await.unwrap();
    s.write_all(line).await.unwrap();
    s
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_wait_for_a_worker_is_inside_the_call_deadline_and_the_queue_is_capped() {
    // R21-03: after its line was read, a request waited for a worker with no deadline and in a queue
    // of any length; the deadline started only once it had a worker
    use tokio::io::AsyncReadExt;
    let path = sock("r21-wait");
    let l = broker::bind(&path).unwrap();
    let secs = std::time::Duration::from_secs;
    let slow = Arc::new(Slow { begin: secs(5), finish: secs(5), finishes: Default::default() });
    let deadline = secs(1);
    let _h = tokio::spawn(broker::serve_with(l, UidSet::current(), slow.clone(), deadline));
    // every worker busy with a call that outlives the deadline
    let mut held = Vec::new();
    for _ in 0..broker::WORKERS {
        held.push(send(&path, BEGIN).await);
    }
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    // WAITERS more wait for a worker; one past them is told "busy" at once
    let t0 = std::time::Instant::now();
    let mut waiting = Vec::new();
    for _ in 0..broker::WAITERS {
        waiting.push(send(&path, FINISH).await);
    }
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let mut over = send(&path, FINISH).await;
    let mut out = String::new();
    tokio::time::timeout(std::time::Duration::from_millis(500), over.read_to_string(&mut out)).await.expect("answered at once").unwrap();
    assert_eq!(out.trim(), r#"{"ok":false,"error":"busy"}"#);
    // each waiter is closed unanswered within one deadline of sending its line (waiting included),
    // not one deadline after it got a worker
    for mut w in waiting {
        let mut out = Vec::new();
        let n = tokio::time::timeout(std::time::Duration::from_secs(3), w.read_to_end(&mut out)).await.expect("closed");
        assert!(matches!(n, Ok(0)), "{n:?} {out:?}");
    }
    assert!(t0.elapsed() < deadline + std::time::Duration::from_millis(900), "{:?}", t0.elapsed());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_client_that_hung_up_while_waiting_costs_no_provider_call() {
    // R21-03 (probe P3: 300 token-endpoint calls were made for 300 clients that had hung up)
    use tokio::io::AsyncReadExt;
    let path = sock("r21-gone");
    let l = broker::bind(&path).unwrap();
    let slow = Arc::new(Slow { begin: std::time::Duration::from_millis(1500), finish: std::time::Duration::ZERO, finishes: Default::default() });
    let _h = tokio::spawn(broker::serve(l, UidSet::current(), slow.clone()));
    let mut held = Vec::new();
    for _ in 0..broker::WORKERS {
        held.push(send(&path, BEGIN).await);
    }
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    for _ in 0..40 {
        drop(send(&path, FINISH).await);
    }
    // and one that stays
    let mut stays = send(&path, FINISH).await;
    let mut out = String::new();
    tokio::time::timeout(std::time::Duration::from_secs(5), stays.read_to_string(&mut out)).await.expect("served once a worker is free").unwrap();
    assert!(out.contains(r#""ok":true"#), "{out}");
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(slow.finishes.load(std::sync::atomic::Ordering::SeqCst), 1, "only the client still there was served");
}

#[tokio::test]
async fn a_failed_jwks_re_read_may_be_retried_after_seconds() {
    // R21-06: the 60 s window started before the fetch, so a re-read that failed (a blip during a
    // real rotation) blocked the next one for a minute
    let f = fake_idp::start().await;
    let (c, _h) = go(&f, "r21-jwks").await;
    assert!(hf_round(&c).await.is_ok());
    let jwks = || f.seen.lock().unwrap().jwks_calls;
    assert_eq!(jwks(), 1);
    // the provider rotates, and its JWKS is down for a moment
    f.set(|k| {
        k.rotated_kid = Some("fake-key-2".into());
        k.jwks_down = true;
    });
    assert!(hf_round(&c).await.is_err());
    assert_eq!(jwks(), 2);
    // not retried at once (a provider that is down is not asked once per sign-in)
    assert!(hf_round(&c).await.is_err());
    assert_eq!(jwks(), 2);
    // but a few seconds later, not a minute
    f.set(|k| k.jwks_down = false);
    tokio::time::sleep(std::time::Duration::from_millis(5200)).await;
    assert!(hf_round(&c).await.is_ok());
    assert_eq!(jwks(), 3);
    // a successful re-read starts the minute: a kid nobody published is not re-read again
    f.set(|k| k.header_kid = Some("never-published".into()));
    assert!(hf_round(&c).await.is_err());
    assert_eq!(jwks(), 3);
}
