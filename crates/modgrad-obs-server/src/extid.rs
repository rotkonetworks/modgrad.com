//! External identity, app side (docs/design/obs-external-identity.md): the flow state the app
//! keeps between `/auth/ext/<provider>/start` and `/callback`, and the places a sign-in may
//! return to. The routes are in [`crate::portal`]; the outbound half is the broker
//! ([`crate::broker`]), the only process with network egress.

use crate::auth::{Issuer, VerifiedIdentity};
use std::time::Instant;

/// A flow, and a pending identity, live this long (design §4.2 and §4.4), seconds.
pub const FLOW_TTL: f64 = 600.0;

/// A pending identity must be acted on (created, or added to an account) this long after the
/// provider's answer came back to its tab, or after a continuation sign-in from that tab, seconds
/// ([`crate::auth::PortalConfig::ext_act_ttl`]; design §4.4, review r26). After that, create and link
/// answer 410 `ext_stale` and it ends: the person starts the sign-in again. This is the window in
/// which someone else at the same browser could still use a login left on the create-or-link
/// screen; [`FLOW_TTL`] stays the limit for the provider round trip itself.
pub const ACT_TTL: f64 = 180.0;

/// Where a finished sign-in goes (design §4.6): a closed set, carried in the flow, never a URL.
#[derive(Debug, Clone, PartialEq)]
pub enum Dest {
    /// The account page.
    Account,
    /// The sign-in page (default for signed-out starts).
    Login,
    /// An anonymous project's board: the sign-in came from its "keep this project" banner.
    Board(String),
}

impl Dest {
    /// `next` as the start link carries it: `account`, `login` or `board:<anon-project>`.
    pub fn parse(s: &str) -> Option<Dest> {
        match s {
            "account" => Some(Dest::Account),
            "login" => Some(Dest::Login),
            _ => {
                let p = s.strip_prefix("board:")?;
                (p.starts_with(crate::auth::ANON_PREFIX) && crate::account::check_project_name_anon(p)).then(|| Dest::Board(p.to_string()))
            }
        }
    }
    /// The path (under the app's own origin, relative to its mount) and fragment. The SPA keeps
    /// its views in the fragment.
    pub fn fragment(&self) -> String {
        match self {
            Dest::Account => "#view=account".into(),
            Dest::Login => "#view=login".into(),
            Dest::Board(p) => format!("#project={p}&claim=1"),
        }
    }
}

/// What the app remembers about one started flow (memory only; the browser holds just its id).
#[derive(Debug, Clone, PartialEq)]
pub struct ExtFlow {
    pub issuer: Issuer,
    pub state: String,
    pub verifier: String,
    pub nonce: String,
    pub dest: Dest,
    /// The session's account when it started: only that session completes it.
    pub account: Option<String>,
    /// The pending identity this flow continues, (its id, the hash of the continuation token the
    /// start spent): started from the create-or-link screen or the account page while that identity
    /// waited, with a token only its tab could get for its nonce (`?pending=<token>`, review r27,
    /// R27-01; before, `?pending=1` from any page of the site). Only then does a sign-in that ends in
    /// an account say a login is waiting (review r22, R22-01).
    pub continues: Option<(String, String)>,
}

/// An identity a provider proved that no account holds yet, waiting for the explicit choice.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtPending {
    pub identity: VerifiedIdentity,
    pub dest: Dest,
    /// The account whose session started the flow (None: signed out). Only that account may add
    /// it; one started signed out may be created, or added by an account signed in here next
    /// (review r21, R21-02).
    pub account: Option<String>,
    /// When the provider's answer came back, for "used in this browser N minutes ago". The pending
    /// identity is memory only, so its times are on the monotonic clock (review r27, R27-02).
    pub started: Instant,
    /// When the person last acted for it in its tab: the callback, then a continuation sign-in from
    /// that tab while it was still live. Create and link need it within [`ACT_TTL`] (review r26).
    pub fresh: Instant,
    /// The hash of the tab nonce: showing, adding and creating need it (review r22, R22-02). It is
    /// never in a URL: the tab that came back from the provider gets it in exchange for [`Self::ticket`]
    /// (review r23, R23-01). Empty until then.
    pub tab: String,
    /// The one-time claim ticket the callback (or a continuation) put in the fragment it sent the tab
    /// back to: (its hash, until when). The first claim spends it and sets [`Self::tab`]; a URL in the
    /// browser's history, copied or planted, carries a spent or expired ticket (review r23, R23-01).
    pub ticket: Option<(String, Instant)>,
    /// A provider continuation's token, (its hash, until when): the tab exchanged its nonce for it
    /// (`POST /api/v1/auth/ext/pending/continue`) just before it navigates to `start?pending=<token>`.
    /// One use, [`CONT_TTL`]; a newer one replaces it (review r27, R27-01).
    pub cont: Option<(String, Instant)>,
    /// The hash of the token a started provider flow spent ([`ExtFlow::continues`]); empty if none.
    /// Only the callback of that flow renews the pending identity for its tab, once.
    pub bound: String,
}

/// A claim ticket lives this long by default (seconds; [`crate::auth::PortalConfig::ext_ticket_ttl`]):
/// the page claims it as it loads.
pub const TICKET_TTL: f64 = 120.0;

/// A provider continuation's token lives this long by default (seconds;
/// [`crate::auth::PortalConfig::ext_cont_ttl`]): the page spends it on the navigation that follows
/// at once (review r27, R27-01).
pub const CONT_TTL: f64 = 60.0;

/// Why a callback failed, as a closed set of codes for the fragment (never free text).
pub const ERR_CODES: &[&str] = &["ext_denied", "ext_failed", "ext_expired", "ext_taken", "ext_reauth", "ext_limit", "ext_other_session", "ext_stale"];

/// The app's handle on the broker: which providers it serves (asked once a minute at most, so
/// `/auth/methods` never waits on it per request) and the client to call it with.
#[derive(Clone)]
pub struct ExtIdp {
    pub client: crate::broker::Client,
    cache: std::sync::Arc<std::sync::Mutex<(Option<std::time::Instant>, Vec<Issuer>)>>,
}

impl ExtIdp {
    pub fn new(client: crate::broker::Client) -> ExtIdp {
        ExtIdp { client, cache: Default::default() }
    }
    /// The providers the broker has a secret for. A broker that is down reads as none, for 10 s.
    pub async fn providers(&self) -> Vec<Issuer> {
        {
            let g = self.cache.lock().unwrap();
            if let Some(at) = g.0 && at.elapsed() < std::time::Duration::from_secs(if g.1.is_empty() { 10 } else { 60 }) {
                return g.1.clone();
            }
        }
        let list = match tokio::time::timeout(std::time::Duration::from_secs(3), self.client.providers()).await {
            Ok(Ok(l)) => l,
            Ok(Err(e)) => {
                tracing::debug!("identity broker: {e}");
                vec![]
            }
            Err(_) => vec![],
        };
        *self.cache.lock().unwrap() = (Some(std::time::Instant::now()), list.clone());
        list
    }
}
