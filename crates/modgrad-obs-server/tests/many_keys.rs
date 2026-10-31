//! Review r14-02: the open writers are bounded by the bytes they hold, not only by their count.
//! 130 runs of 4,096 maximum-length keys with 64 KiB summaries, written round-robin, stay inside
//! the byte bound (the count bound alone let them hold 692 MB). Its own test binary: the
//! process's resident size is the measurement.

use modgrad_obs::Item;
use modgrad_obs_server::state::{OPEN_BYTES, OPEN_RUNS};
use modgrad_obs_server::*;
use serde_json::json;
use tower::Service;

fn rss_kb() -> u64 {
    std::fs::read_to_string("/proc/self/statm").unwrap().split_whitespace().nth(1).unwrap().parse::<u64>().unwrap() * 4
}

#[test]
fn long_keys_and_big_summaries_stay_inside_the_byte_bound() {
    const RUNS: usize = 130;
    const KEYS: usize = 4_095; // plus "s1" below: the 4,096-key cap
    let root = std::env::temp_dir().join(format!("obs-many-keys-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let long = |k: usize| format!("{k:04}_{}", "x".repeat(250));
    let keys: Vec<String> = (0..KEYS).map(|k| format!("m:{}", long(k))).collect();
    let keys_json = serde_json::to_vec(&keys).unwrap();
    // about 64 KiB of tiny keys
    let summary: serde_json::Map<String, serde_json::Value> = (0..6_000).map(|k| (format!("s{k}"), json!(0))).collect();
    let summary_json = serde_json::to_vec(&json!({ "summary": summary, "elapsed_s": 1.0 })).unwrap();
    for r in 0..RUNS {
        let d = root.join("runs").join(format!("p/r{r}"));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("config.json"), br#"{"name":"r","config":{},"meta":{"start_unix":1.0}}"#).unwrap();
        std::fs::write(d.join("metrics.jsonl"), b"{\"step\":0,\"t\":0,\"s0\":1}\n").unwrap();
        std::fs::write(d.join(modgrad_obs::KEYS_FILE), &keys_json).unwrap();
        std::fs::write(d.join("summary.json"), &summary_json).unwrap();
        // a writer killed mid-rename leaves these (review r14-09): startup sweeps them
        std::fs::write(d.join("summary.json.tmp"), b"{").unwrap();
        std::fs::write(d.join(".keys.json.tmp"), b"[").unwrap();
    }
    let (mut state, _rx) = State::open(&root).unwrap();
    assert!(!root.join("runs/p/r0/summary.json.tmp").exists() && !root.join("runs/p/r0/.keys.json.tmp").exists(), "writer temp files are swept at startup");
    let before = rss_kb();
    let mut peak = 0usize;
    for cycle in 0..3u64 {
        for r in 0..RUNS {
            let rec = Record::Log { step: 1 + cycle, t: Some(2.0), items: vec![(long(0), Item::Scalar(cycle as f64)), ("s1".into(), Item::Scalar(2.0))] };
            futures_util::FutureExt::now_or_never(state.call(StateRequest::Append { run: format!("p/r{r}"), records: vec![rec] })).unwrap().unwrap();
            peak = peak.max(state.open_bytes());
            assert!(state.open_writers() <= OPEN_RUNS);
        }
    }
    // each writer here is estimated at about 2 MiB; the bound is what matters
    assert!(peak <= OPEN_BYTES + (4 << 20), "open writers held an estimated {peak} bytes");
    assert!(state.open_writers() < OPEN_RUNS, "the byte bound closed writers before the count bound ({} open)", state.open_writers());
    let grew_mb = rss_kb().saturating_sub(before) / 1024;
    assert!(grew_mb < 100, "the round-robin grew the process by {grew_mb} MB");
    // closing a writer lost nothing: the summary of an early run carries the last write
    let s: serde_json::Value = serde_json::from_slice(&std::fs::read(root.join("runs/p/r0/summary.json")).unwrap()).unwrap();
    assert_eq!(s["summary"]["s1"], 2.0);
    assert_eq!(s["summary"]["s5999"], 0, "the rest of the summary is kept");
    let _ = std::fs::remove_dir_all(&root);
}
