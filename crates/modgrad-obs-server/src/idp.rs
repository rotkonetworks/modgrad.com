//! The providers behind the identity broker (docs/design/obs-external-identity.md §3, §5): the
//! only code in this crate that makes outbound calls. Hugging Face is OpenID Connect (endpoints
//! from its discovery document, the ID token verified against its JWKS); GitHub is plain OAuth
//! plus `GET /user`, whose numeric `id` is the subject. Either way the result is a
//! [`VerifiedIdentity`] and nothing else: the provider's access token is read once and dropped
//! with the reply, and the scopes asked for are the minimum (`openid profile`; none on GitHub).
//!
//! Every reply read is bounded and every call has a deadline. Redirects are not followed.

use crate::auth::{Issuer, VerifiedIdentity};
use crate::broker::{Begun, Providers};
use base64::Engine;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::URL_SAFE_NO_PAD;
/// The most a provider's reply may be.
const MAX_REPLY: u64 = 64 << 10;
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// Discovery and the JWKS are re-read this often.
const DISCOVERY_TTL: Duration = Duration::from_secs(3600);
/// An ID token signed by a key the cached JWKS does not have (the provider rotated) re-reads the
/// JWKS, at most this often (review r20, R20-06: a made-up `kid` must not make every call fetch).
const JWKS_REFETCH_EVERY: Duration = Duration::from_secs(60);
/// A failed discovery is the answer for this long: callers do not each wait out a provider that is down.
const FAILURE_TTL: Duration = Duration::from_secs(5);
/// Clock skew allowed on `exp`.
const LEEWAY: u64 = 60;

pub const HF_ISSUER: &str = "https://huggingface.co";
pub const GITHUB_AUTHORIZE: &str = "https://github.com/login/oauth/authorize";
pub const GITHUB_TOKEN: &str = "https://github.com/login/oauth/access_token";
pub const GITHUB_API: &str = "https://api.github.com";
/// What GitHub's `iss` (RFC 9207) would be, if it sends one.
pub const GITHUB_ISS: &str = "https://github.com/login/oauth";

#[derive(Clone)]
pub struct Client {
    pub id: String,
    pub secret: String,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Client({}, <secret>)", self.id)
    }
}

/// Which providers run and where they are. The URLs default to the real providers; tests point
/// them at a fake on loopback (the binary refuses non-https ones).
#[derive(Debug, Clone)]
pub struct Config {
    pub hf: Option<Client>,
    pub github: Option<Client>,
    pub hf_issuer: String,
    pub github_authorize: String,
    pub github_token: String,
    pub github_api: String,
}

impl Default for Config {
    fn default() -> Self {
        Config { hf: None, github: None, hf_issuer: HF_ISSUER.into(), github_authorize: GITHUB_AUTHORIZE.into(), github_token: GITHUB_TOKEN.into(), github_api: GITHUB_API.into() }
    }
}

struct Disco {
    at: Instant,
    authorize: String,
    token: String,
    jwks_uri: String,
    jwks: Value,
}

#[derive(Default)]
struct DiscoCache {
    disco: Option<Disco>,
    /// The last failed fetch and why (see [`FAILURE_TTL`]).
    failed: Option<(Instant, String)>,
    /// The last JWKS re-read for an unknown key that succeeded (see [`JWKS_REFETCH_EVERY`]).
    refetched: Option<Instant>,
    /// The last one that failed: the next may come [`FAILURE_TTL`] later, not a minute (review r21,
    /// R21-06: a blip during a real rotation blocked Hugging Face sign-in for 60 s).
    refetch_failed: Option<Instant>,
}

pub struct Idp {
    cfg: Config,
    agent: ureq::Agent,
    /// Held only to read or store, never across a network call.
    disco: Mutex<DiscoCache>,
    /// Held by the one caller fetching discovery or the JWKS; the others wait for its answer
    /// instead of fetching too (review r20, R20-06: a 20 s fetch used to hold `disco`).
    fetching: Mutex<()>,
}

fn rand_b64(n: usize) -> Result<String, String> {
    let mut b = vec![0u8; n];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b).map_err(|_| "no randomness".to_string())?;
    Ok(B64.encode(b))
}

/// RFC 3986 percent-encoding of one query component or form value.
pub fn enc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

fn form(pairs: &[(&str, &str)]) -> String {
    pairs.iter().map(|(k, v)| format!("{}={}", enc(k), enc(v))).collect::<Vec<_>>().join("&")
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl Idp {
    pub fn new(cfg: Config) -> Idp {
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(CALL_TIMEOUT)).max_redirects(0).http_status_as_error(false).build().into();
        Idp { cfg, agent, disco: Mutex::default(), fetching: Mutex::new(()) }
    }

    fn get_json(&self, url: &str, headers: &[(&str, &str)]) -> Result<Value, String> {
        let mut r = self.agent.get(url);
        for (k, v) in headers {
            r = r.header(*k, *v);
        }
        let mut resp = r.call().map_err(|e| format!("GET {url}: {e}"))?;
        self.json_reply(url, &mut resp)
    }

    fn post_form(&self, url: &str, body: &str, headers: &[(&str, &str)]) -> Result<Value, String> {
        let mut r = self.agent.post(url).header("Content-Type", "application/x-www-form-urlencoded").header("Accept", "application/json");
        for (k, v) in headers {
            r = r.header(*k, *v);
        }
        let mut resp = r.send(body.as_bytes()).map_err(|e| format!("POST {url}: {e}"))?;
        self.json_reply(url, &mut resp)
    }

    fn json_reply(&self, url: &str, resp: &mut ureq::http::Response<ureq::Body>) -> Result<Value, String> {
        let status = resp.status().as_u16();
        let text = resp.body_mut().with_config().limit(MAX_REPLY).read_to_string().map_err(|e| format!("{url}: {e}"))?;
        if !(200..300).contains(&status) {
            // the body can carry the provider's error code; it never carries ours
            return Err(format!("{url}: HTTP {status}"));
        }
        serde_json::from_str(&text).map_err(|_| format!("{url}: not JSON"))
    }

    /// The cached answer, if there is one to give: a fresh discovery, or a recent failure.
    fn cached(&self) -> Option<Result<(String, String, Value), String>> {
        let g = self.disco.lock().unwrap();
        if let Some(d) = g.disco.as_ref().filter(|d| d.at.elapsed() <= DISCOVERY_TTL) {
            return Some(Ok((d.authorize.clone(), d.token.clone(), d.jwks.clone())));
        }
        g.failed.as_ref().filter(|(at, _)| at.elapsed() < FAILURE_TTL).map(|(_, e)| Err(e.clone()))
    }

    fn discovery(&self) -> Result<(String, String, Value), String> {
        if let Some(r) = self.cached() {
            return r;
        }
        let _one = self.fetching.lock().unwrap();
        // fetched (or failed) while this caller waited
        if let Some(r) = self.cached() {
            return r;
        }
        let got = self.fetch_discovery();
        let mut g = self.disco.lock().unwrap();
        match got {
            Ok(d) => {
                let r = (d.authorize.clone(), d.token.clone(), d.jwks.clone());
                (g.disco, g.failed) = (Some(d), None);
                Ok(r)
            }
            Err(e) => {
                g.failed = Some((Instant::now(), e.clone()));
                Err(e)
            }
        }
    }

    fn fetch_discovery(&self) -> Result<Disco, String> {
        let issuer = self.cfg.hf_issuer.trim_end_matches('/');
        let doc = self.get_json(&format!("{issuer}/.well-known/openid-configuration"), &[])?;
        // OIDC Discovery §4.3: the document must name the issuer it was fetched for
        if doc["issuer"].as_str() != Some(issuer) {
            return Err("discovery document names another issuer".into());
        }
        let field = |k: &str| doc[k].as_str().map(String::from).ok_or_else(|| format!("discovery has no {k}"));
        let jwks_uri = field("jwks_uri")?;
        let jwks = self.get_json(&jwks_uri, &[])?;
        Ok(Disco { at: Instant::now(), authorize: field("authorization_endpoint")?, token: field("token_endpoint")?, jwks_uri, jwks })
    }

    /// The JWKS to check a token signed with `kid` against: the cached one, or, when it lacks
    /// that key, one re-read (at most once per [`JWKS_REFETCH_EVERY`], whoever asks).
    fn jwks_for(&self, kid: &str, cached: Value) -> Value {
        if jwks_has(&cached, kid) {
            return cached;
        }
        let _one = self.fetching.lock().unwrap();
        let uri = {
            let g = self.disco.lock().unwrap();
            // another caller re-read it while this one waited
            if let Some(d) = g.disco.as_ref().filter(|d| jwks_has(&d.jwks, kid)) {
                return d.jwks.clone();
            }
            if g.refetched.is_some_and(|t| t.elapsed() < JWKS_REFETCH_EVERY) || g.refetch_failed.is_some_and(|t| t.elapsed() < FAILURE_TTL) {
                return cached;
            }
            // the window starts when a re-read is done (single flight: `fetching` is held across it)
            match g.disco.as_ref() {
                Some(d) => d.jwks_uri.clone(),
                None => return cached,
            }
        };
        match self.get_json(&uri, &[]) {
            Ok(jwks) => {
                tracing::info!("idp: re-read the JWKS for a key it did not have");
                let mut g = self.disco.lock().unwrap();
                (g.refetched, g.refetch_failed) = (Some(Instant::now()), None);
                if let Some(d) = g.disco.as_mut() {
                    d.jwks = jwks.clone();
                }
                jwks
            }
            Err(e) => {
                tracing::warn!("idp: JWKS re-read failed: {e}");
                self.disco.lock().unwrap().refetch_failed = Some(Instant::now());
                cached
            }
        }
    }

    fn client(&self, p: Issuer) -> Result<&Client, String> {
        match p {
            Issuer::HuggingFace => self.cfg.hf.as_ref(),
            Issuer::GitHub => self.cfg.github.as_ref(),
        }
        .ok_or_else(|| format!("{} is not configured", p.title()))
    }
}

impl Providers for Idp {
    fn configured(&self) -> Vec<Issuer> {
        Issuer::ALL.into_iter().filter(|p| self.client(*p).is_ok()).collect()
    }

    fn begin(&self, provider: Issuer, redirect_uri: &str) -> Result<Begun, String> {
        let c = self.client(provider)?;
        let (state, verifier, nonce) = (rand_b64(32)?, rand_b64(48)?, rand_b64(32)?);
        let challenge = B64.encode(Sha256::digest(verifier.as_bytes()));
        let (base, mut q) = match provider {
            Issuer::HuggingFace => {
                let (authorize, _, _) = self.discovery()?;
                (authorize, vec![("scope", "openid profile"), ("nonce", nonce.as_str())])
            }
            // no scopes: GET /user works for a token with none
            Issuer::GitHub => (self.cfg.github_authorize.clone(), vec![]),
        };
        q.extend([("response_type", "code"), ("client_id", c.id.as_str()), ("redirect_uri", redirect_uri), ("state", state.as_str()), ("code_challenge", challenge.as_str()), ("code_challenge_method", "S256")]);
        let url = format!("{base}{}{}", if base.contains('?') { '&' } else { '?' }, form(&q));
        Ok(Begun { url, state, verifier, nonce })
    }

    fn finish(&self, provider: Issuer, redirect_uri: &str, code: &str, verifier: &str, nonce: &str, iss: Option<&str>) -> Result<VerifiedIdentity, String> {
        let c = self.client(provider)?;
        match provider {
            Issuer::HuggingFace => {
                let (_, token_endpoint, jwks) = self.discovery()?;
                // RFC 9207: an `iss` the provider sent must be the provider we started with
                if let Some(i) = iss && i != self.cfg.hf_issuer.trim_end_matches('/') {
                    return Err(format!("authorisation response from another issuer ({i:?})"));
                }
                let basic = base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", enc(&c.id), enc(&c.secret)));
                let body = form(&[("grant_type", "authorization_code"), ("code", code), ("redirect_uri", redirect_uri), ("code_verifier", verifier)]);
                let tok = self.post_form(&token_endpoint, &body, &[("Authorization", &format!("Basic {basic}"))])?;
                let id_token = tok["id_token"].as_str().ok_or("the token reply has no id_token")?;
                // a key the provider rotated in since the JWKS was read: read it again (bounded)
                let jwks = match token_kid(id_token) {
                    Some(kid) => self.jwks_for(&kid, jwks),
                    None => jwks,
                };
                // the access token in `tok` is never read: it goes out of scope with this reply
                let claims = verify_id_token(id_token, &jwks, self.cfg.hf_issuer.trim_end_matches('/'), &c.id, nonce, now_secs())?;
                Ok(VerifiedIdentity { issuer: Issuer::HuggingFace, subject: claims.sub, display: claims.display })
            }
            Issuer::GitHub => {
                // TODO(R20-05): GitHub does not document RFC 9207's `iss`. Once real callbacks show
                // it always comes, require it here. Logged as present/absent only.
                tracing::info!("github callback: iss {}", if iss.is_some() { "present" } else { "absent" });
                if let Some(i) = iss && i != GITHUB_ISS {
                    return Err(format!("authorisation response from another issuer ({i:?})"));
                }
                let body = form(&[("client_id", &c.id), ("client_secret", &c.secret), ("code", code), ("redirect_uri", redirect_uri), ("code_verifier", verifier)]);
                let tok = self.post_form(&self.cfg.github_token, &body, &[])?;
                let access = tok["access_token"].as_str().ok_or_else(|| format!("the token reply has no access_token ({})", tok["error"].as_str().unwrap_or("?")))?;
                let user = self.get_json(&format!("{}/user", self.cfg.github_api.trim_end_matches('/')), &[("Authorization", &format!("Bearer {access}")), ("Accept", "application/vnd.github+json"), ("User-Agent", "modgrad-idp-broker"), ("X-GitHub-Api-Version", "2022-11-28")])?;
                // the numeric id, never the login (logins are renamed and reused)
                let id = user["id"].as_u64().ok_or("GET /user has no numeric id")?;
                Ok(VerifiedIdentity { issuer: Issuer::GitHub, subject: id.to_string(), display: user["login"].as_str().map(String::from) })
            }
        }
    }
}

fn jwks_has(jwks: &Value, kid: &str) -> bool {
    jwks["keys"].as_array().is_some_and(|k| k.iter().any(|k| k["kid"].as_str() == Some(kid)))
}

/// The `kid` a JWT's header names, if it parses (the signature is checked later, against it).
fn token_kid(token: &str) -> Option<String> {
    let h = B64.decode(token.split('.').next()?).ok()?;
    serde_json::from_slice::<Value>(&h).ok()?["kid"].as_str().map(String::from)
}

#[derive(Debug, PartialEq)]
pub struct Claims {
    pub sub: String,
    pub display: Option<String>,
}

/// Verify an RS256 ID token (OIDC Core §3.1.3.7): the signature against the JWKS key named by
/// `kid`, then `iss`, `aud` (and `azp`), `exp` and `nonce`. Pure, so it is tested without a network.
pub fn verify_id_token(token: &str, jwks: &Value, issuer: &str, client_id: &str, nonce: &str, now: u64) -> Result<Claims, String> {
    let mut parts = token.split('.');
    let (Some(h), Some(p), Some(s), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else { return Err("the ID token is not a JWT".into()) };
    let dec = |x: &str| B64.decode(x).map_err(|_| "the ID token is not base64url".to_string());
    let header: Value = serde_json::from_slice(&dec(h)?).map_err(|_| "bad JWT header")?;
    // exactly RS256: never `none`, never an HMAC keyed with a public value
    if header["alg"].as_str() != Some("RS256") {
        return Err("the ID token is not RS256".into());
    }
    let kid = header["kid"].as_str().ok_or("the ID token names no key")?;
    let key = jwks["keys"].as_array().and_then(|k| k.iter().find(|k| k["kid"].as_str() == Some(kid) && k["kty"] == "RSA")).ok_or("the ID token's key is not in the JWKS")?;
    let (n, e) = (dec(key["n"].as_str().ok_or("JWK without n")?)?, dec(key["e"].as_str().ok_or("JWK without e")?)?);
    let signed = format!("{h}.{p}");
    ring::signature::RsaPublicKeyComponents { n: &n, e: &e }
        .verify(&ring::signature::RSA_PKCS1_2048_8192_SHA256, signed.as_bytes(), &dec(s)?)
        .map_err(|_| "the ID token's signature does not verify")?;
    let c: Value = serde_json::from_slice(&dec(p)?).map_err(|_| "bad JWT claims")?;
    if c["iss"].as_str() != Some(issuer) {
        return Err("the ID token is from another issuer".into());
    }
    let aud_ok = match &c["aud"] {
        Value::String(a) => a == client_id,
        // more than one audience: the party it was issued to must be us (OIDC Core §3.1.3.7 items 4-5;
        // a one-element list is one audience)
        Value::Array(a) => a.iter().any(|a| a.as_str() == Some(client_id)) && (a.len() == 1 || c["azp"].as_str() == Some(client_id)),
        _ => false,
    };
    // an `azp` there is must be us, whatever `aud` is
    if !aud_ok || c.get("azp").is_some_and(|z| z.as_str() != Some(client_id)) {
        return Err("the ID token is for another client".into());
    }
    if c["exp"].as_u64().is_none_or(|e| e + LEEWAY <= now) {
        return Err("the ID token has expired".into());
    }
    if c["nonce"].as_str() != Some(nonce) || nonce.is_empty() {
        return Err("the ID token's nonce is not this flow's".into());
    }
    let sub = c["sub"].as_str().filter(|s| !s.is_empty() && s.len() <= 255).ok_or("the ID token has no subject")?;
    // the username, else the free-text name, whichever is not blank once cleaned (review r22, R22-04)
    let shown = |k: &str| c[k].as_str().filter(|v| !crate::auth::clean_display(v).is_empty());
    let display = shown("preferred_username").or_else(|| shown("name")).map(String::from);
    Ok(Claims { sub: sub.into(), display })
}
