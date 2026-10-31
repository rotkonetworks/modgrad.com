//! Review r13-04: a store of thousands of runs starts with bounded memory and keeps a bounded
//! set of writers open. Its own test binary: the process's resident size is the measurement, and
//! nothing else may run in it.

use modgrad_obs::Item;
use modgrad_obs_server::state::OPEN_RUNS;
use modgrad_obs_server::*;
use serde_json::json;
use tower::Service;

fn rss_kb() -> u64 {
    std::fs::read_to_string("/proc/self/statm").unwrap().split_whitespace().nth(1).unwrap().parse::<u64>().unwrap() * 4
}

#[test]
fn thousands_of_runs_start_small_and_writers_stay_bounded() {
    const RUNS: usize = 2_200;
    const KEYS: usize = 1_024;
    let root = std::env::temp_dir().join(format!("obs-many-runs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    // every run carries what made the old startup hold ~170 KB each: a key set and a summary
    let keys: Vec<String> = (0..KEYS).map(|k| format!("m:metric_number_{k:05}")).collect();
    let keys_json = serde_json::to_vec(&keys).unwrap();
    let summary: serde_json::Map<String, serde_json::Value> = (0..KEYS).map(|k| (format!("metric_number_{k:05}"), json!(k as f64 * 0.5))).collect();
    let summary_json = serde_json::to_vec(&json!({ "summary": summary, "elapsed_s": 1.0 })).unwrap();
    for r in 0..RUNS {
        let d = root.join("runs").join(format!("p/r{r}"));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("config.json"), br#"{"name":"r","config":{},"meta":{"start_unix":1.0}}"#).unwrap();
        std::fs::write(d.join("metrics.jsonl"), b"{\"step\":0,\"t\":0,\"metric_number_00000\":1}\n{\"step\":1,\"t\":1,\"metr").unwrap();
        std::fs::write(d.join(modgrad_obs::KEYS_FILE), &keys_json).unwrap();
        std::fs::write(d.join("summary.json"), &summary_json).unwrap();
    }
    let before = rss_kb();
    let (mut state, rx) = State::open(&root).unwrap();
    let grew_mb = (rss_kb().saturating_sub(before)) / 1024;
    assert_eq!(state.open_writers(), 0, "startup opens no writer");
    assert!(grew_mb < 40, "startup of {RUNS} runs grew the process by {grew_mb} MB");
    // the torn tail was repaired without opening the run
    let head = "{\"step\":0,\"t\":0,\"metric_number_00000\":1}\n".len() as u64;
    assert_eq!(rx.borrow().runs["p/r0"].committed[0], head);
    assert_eq!(std::fs::metadata(root.join("runs/p/r0/metrics.jsonl")).unwrap().len(), head);

    // writes to 300 different runs: never more than OPEN_RUNS open, and every write lands
    for r in 0..300 {
        let rec = Record::Log { step: 5, t: Some(2.0), items: vec![("metric_number_00000".into(), Item::Scalar(r as f64))] };
        futures_util::FutureExt::now_or_never(state.call(StateRequest::Append { run: format!("p/r{r}"), records: vec![rec] })).unwrap().unwrap();
        assert!(state.open_writers() <= OPEN_RUNS);
    }
    assert_eq!(state.open_writers(), OPEN_RUNS);
    let grew_mb = (rss_kb().saturating_sub(before)) / 1024;
    assert!(grew_mb < 120, "{OPEN_RUNS} open writers grew the process by {grew_mb} MB");
    // an evicted run's last values were persisted, and its summary survives a reopen
    let s: serde_json::Value = serde_json::from_slice(&std::fs::read(root.join("runs/p/r0/summary.json")).unwrap()).unwrap();
    assert_eq!(s["summary"]["metric_number_00000"], 0.0);
    assert_eq!(s["summary"]["metric_number_00001"], 0.5, "the rest of the summary is kept");
    let rec = Record::Log { step: 6, t: Some(3.0), items: vec![("metric_number_00002".into(), Item::Scalar(9.0))] };
    futures_util::FutureExt::now_or_never(state.call(StateRequest::Append { run: "p/r0".into(), records: vec![rec] })).unwrap().unwrap();
    assert!(state.open_writers() <= OPEN_RUNS);
    let _ = std::fs::remove_dir_all(&root);
}
