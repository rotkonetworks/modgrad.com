//! External identity, app side (docs/design/obs-external-identity.md): the flow state the app
//! keeps between `/auth/ext/<provider>/start` and `/callback`, and the places a sign-in may
//! return to. The routes are in [`crate::portal`]; the outbound half is the broker
//! ([`crate::broker`]), the only process with network egress.

use crate::auth::{Issuer, VerifiedIdentity};

/// A flow, and a pending identity, live this long (design §4.2 and §4.4), seconds.
pub const FLOW_TTL: f64 = 600.0;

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
}

/// An identity a provider proved that no account holds yet, waiting for the explicit choice.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtPending {
    pub identity: VerifiedIdentity,
    pub dest: Dest,
}

/// Why a callback failed, as a closed set of codes for the fragment (never free text).
pub const ERR_CODES: &[&str] = &["ext_denied", "ext_failed", "ext_expired", "ext_taken", "ext_reauth", "ext_limit", "ext_other_session"];
