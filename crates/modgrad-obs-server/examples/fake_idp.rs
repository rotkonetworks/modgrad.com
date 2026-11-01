//! A fake Hugging Face + GitHub and an identity broker in front of them, for driving the sign-in
//! screens in a real browser (nothing leaves the machine):
//!
//!   cargo run -p modgrad-obs-server --example fake_idp -- <fake port> <broker socket>
//!   modgrad-server … --public-url http://localhost:<port> --idp-broker-socket <broker socket>
//!
//! The fake approves every authorisation at once, so one navigation to `/auth/ext/hf/start`
//! runs the whole round trip. It is the same code as the tests' (`tests/common/fake_idp.rs`).

#[path = "../tests/common/fake_idp.rs"]
mod fake_idp;

use modgrad_obs_server::broker::{self, UidSet};
use modgrad_obs_server::idp::Idp;
use std::sync::Arc;

#[tokio::main]
async fn main() {
    let a: Vec<String> = std::env::args().collect();
    let port: u16 = a.get(1).and_then(|p| p.parse().ok()).expect("usage: fake_idp <fake port> <broker socket>");
    let sock = a.get(2).expect("usage: fake_idp <fake port> <broker socket>");
    let fake = fake_idp::start_on(port).await;
    let l = broker::bind(std::path::Path::new(sock)).unwrap();
    eprintln!("fake provider on {}, broker on {sock}", fake.base);
    broker::serve(l, UidSet::current(), Arc::new(Idp::new(fake.idp_config()))).await;
}
