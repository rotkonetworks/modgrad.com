//! The same bytes must give the same records and the same skipped count
//! however they are cut into chunks (design `obs-client-side.md` §4.1): the
//! wasm reader is fed HTTP ranges whose boundaries fall anywhere.

use modgrad_obs_format::{ArraySel, ChunkScanner, LineSplitter, MetricSel, Piece};
use std::collections::BTreeSet;

const METRICS: &str = concat!(
    "{\"step\":1,\"t\":0.5,\"a\":1,\"b\":null,\"c\":\"s\",\"d\":true,\"e\":[1],\"f\":{\"x\":1},\"g\":-2,\"h\":1.5e3}\n",
    "{\"step\":2,\"t\":null,\"a\":2}\n{\"step\":3,\"t\":\"x\"}\n{\"step\":-1,\"a\":1}\n{\"a\":1}\n[1,2]\n\n  \n",
    "{\"step\":6,\"\\u0061\":1,\"step2\":2}\n{\"step\":7,\"a\":1,\"a\":2}\n{\"step\":8} trailing\n{\"step\":9,\"a\":1}  \r\n",
    "{\"step\":10,\"é\":\"\u{1F600}\",\"a\":1}\n{\"step\":13,\"a\":9"
);

fn arrays() -> String {
    let arr = |step: &str, key: &str, shape: &str, b64: &str, extra: &str| format!("{{\"step\":{step},\"key\":{key},\"shape\":{shape},\"b64\":{b64}{extra}}}\n");
    [
        arr("1", "\"k\"", "[2]", "\"AACAPwAAAEA=\"", ",\"t\":2.5,\"kind\":\"tensor\""),
        arr("3", "\"h\"", "[2]", "\"AACAPwAAAEA=\"", ",\"kind\":\"histogram\",\"edges\":[1,2,\"x\"]"),
        arr("4", "\"p\"", "[2]", "\"AACAPwAAAEA=\"", ",\"labels_b64\":\"AACAPwAAAEA=\""),
        arr("6", "\"k\"", "[3]", "\"AACAPwAAAEA=\"", ""),
        arr("9", "\"k\"", "[2]", "\"%%%\"", ""),
        "not json\n".into(),
        arr("2", "\"k\"", "[2]", "\"AACAPwAAAEA=\"", ""),
        "{\"step\":13,\"key\":\"k\",\"shape\":[1],\"b64\":\"AAAA".into(),
    ]
    .concat()
}

const EVENTS: &str = concat!(
    "{\"step\":1,\"text\":\"a\",\"t\":1}\n{\"step\":2,\"text\":5}\n{\"text\":\"x\"}\n",
    "{\"step\":3,\"text\":\"esc\\\"aped \\u00e9\\n\"}\n[1]\n{\"step\":6,\"text\":\"torn"
);

/// Chunk sizes cutting `b` at every position of a repeating pattern.
fn cuts(len: usize, how: &str) -> Vec<usize> {
    match how {
        "1" => vec![1; len],
        "7" => vec![7; len / 7 + 1],
        "4096" => vec![4096; len / 4096 + 1],
        "whole" => vec![len.max(1)],
        // pseudo-random split points, several seeds
        s => {
            let mut x: u64 = s.parse().unwrap();
            let mut v = Vec::new();
            let mut tot = 0;
            while tot < len {
                x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let n = 1 + (x >> 33) as usize % 40;
                v.push(n);
                tot += n;
            }
            v
        }
    }
}

fn feed_all(bytes: &[u8], how: &str, mut f: impl FnMut(&mut ChunkScanner, &[u8])) -> ChunkScanner {
    let mut sc = ChunkScanner::default();
    let mut pos = 0;
    for n in cuts(bytes.len(), how) {
        if pos >= bytes.len() {
            break;
        }
        let end = (pos + n).min(bytes.len());
        f(&mut sc, &bytes[pos..end]);
        pos = end;
    }
    sc.finish();
    sc
}

const HOWS: [&str; 8] = ["whole", "1", "7", "4096", "11", "12345", "999", "31337"];

#[test]
fn metrics_are_independent_of_chunking() {
    for sel in [MetricSel::All, MetricSel::Keys(["a".to_string(), "g".to_string()].into())] {
        let run = |how: &str| {
            let mut out = Vec::new();
            let sc = feed_all(METRICS.as_bytes(), how, |sc, c| sc.metrics(c, &sel, |s, t, cells| out.push(format!("{s} {t:?} {cells:?}"))));
            (out, sc.skipped)
        };
        let want = run("whole");
        assert!(want.0.len() >= 5 && want.1 >= 4, "fixture must exercise rows and skips: {want:?}");
        for how in HOWS {
            assert_eq!(run(how), want, "{how}");
        }
    }
}

#[test]
fn arrays_are_independent_of_chunking() {
    let text = arrays();
    for sel in [ArraySel::All, ArraySel::Meta, ArraySel::key("k"), ArraySel::Key { key: "k".into(), steps: Some(BTreeSet::from([1u64, 2])) }] {
        let run = |how: &str| {
            let mut out = Vec::new();
            let sc = feed_all(text.as_bytes(), how, |sc, c| sc.arrays(c, &sel, |r| out.push(format!("{r:?}"))));
            (out, sc.skipped)
        };
        let want = run("whole");
        assert!(!want.0.is_empty());
        for how in HOWS {
            assert_eq!(run(how), want, "{how} {sel:?}");
        }
    }
}

#[test]
fn events_are_independent_of_chunking() {
    let run = |how: &str| {
        let mut out = Vec::new();
        let sc = feed_all(EVENTS.as_bytes(), how, |sc, c| sc.events(c, |s, t, x| out.push(format!("{s} {t:?} {x:?}"))));
        (out, sc.skipped)
    };
    let want = run("whole");
    assert_eq!(want.0.len(), 2);
    // bad text, missing step, non-object, and the torn tail
    assert_eq!(want.1, 4);
    for how in HOWS {
        assert_eq!(run(how), want, "{how}");
    }
}

#[test]
fn overlong_lines_are_dropped_at_any_split() {
    let big = "a".repeat(100);
    let text = format!("{{\"step\":0,\"x\":1}}\n{{\"step\":1,\"pad\":\"{big}\"}}\n{{\"step\":2,\"x\":1}}\n{{\"step\":3,\"pad\":\"{big}");
    let run = |how: &str| {
        let mut sc = ChunkScanner::new(64);
        let mut out = Vec::new();
        let mut pos = 0;
        for n in cuts(text.len(), how) {
            if pos >= text.len() {
                break;
            }
            let end = (pos + n).min(text.len());
            sc.metrics(&text.as_bytes()[pos..end], &MetricSel::All, |s, _, _| out.push(s));
            // the carry never exceeds the cap
            assert!(sc.pending() <= 64);
            pos = end;
        }
        sc.finish();
        (out, sc.skipped)
    };
    for how in HOWS {
        // the long line and the overlong torn tail
        assert_eq!(run(how), (vec![0, 2], 2), "{how}");
    }
}

#[test]
fn a_torn_tail_waits_for_its_newline() {
    let mut sc = ChunkScanner::default();
    let mut steps = Vec::new();
    sc.metrics(b"{\"step\":1}\n{\"ste", &MetricSel::All, |s, _, _| steps.push(s));
    assert_eq!((steps.clone(), sc.pending(), sc.skipped), (vec![1], 5, 0));
    sc.metrics(b"p\":2}\n", &MetricSel::All, |s, _, _| steps.push(s));
    assert_eq!((steps, sc.pending(), sc.finish()), (vec![1, 2], 0, 0));
}

#[test]
fn splitter_lines_do_not_depend_on_chunking() {
    let data = b"one\n\ntwo\r\nthree\nfour";
    let run = |how: &str| {
        let mut sp = LineSplitter::new(1 << 20);
        let mut out = Vec::new();
        let mut pos = 0;
        for n in cuts(data.len(), how) {
            if pos >= data.len() {
                break;
            }
            let end = (pos + n).min(data.len());
            sp.feed(&data[pos..end], |p| match p {
                Piece::Line(b) => out.push(b.to_vec()),
                Piece::Overlong => out.push(b"!".to_vec()),
            });
            pos = end;
        }
        (out, sp.finish())
    };
    let want = run("whole");
    assert_eq!(want.0, [b"one".to_vec(), b"".to_vec(), b"two\r".to_vec(), b"three".to_vec()]);
    assert!(want.1);
    for how in HOWS {
        assert_eq!(run(how), want, "{how}");
    }
}
