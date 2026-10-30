//! `/pipe.py` (the stdlib streaming pipe the quickstart hands out) against a
//! real server on a loopback port. Skipped when `python3` is not installed.

use modgrad_obs_server::auth::{Auth, AuthConfig};
use modgrad_obs_server::http::{AppState, router};
use modgrad_obs_server::{IngestConfig, open};
use serde_json::Value;
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("obs-pipe-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn have_python() -> bool {
    Command::new("python3").arg("-c").arg("pass").status().is_ok_and(|s| s.success())
}

/// Blocking GET/POST with curl-free std: one HTTP/1.1 request, JSON reply.
fn http(base: &str, method: &str, path: &str, body: &str) -> Value {
    use std::io::{Read, Write};
    let addr = base.trim_start_matches("http://");
    let mut s = std::net::TcpStream::connect(addr).unwrap();
    write!(s, "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    let body = out.split_once("\r\n\r\n").unwrap().1;
    serde_json::from_str(body).unwrap_or_else(|_| Value::String(body.into()))
}

#[tokio::test(flavor = "multi_thread")]
async fn wrap_mode_records_the_exit_code_and_pipe_mode_still_finishes() {
    if !have_python() {
        eprintln!("python3 not found; skipping");
        return;
    }
    let root = tmp("srv");
    let (ingest, read) = open(&root, IngestConfig::default()).unwrap();
    let auth = Auth::open(&root, AuthConfig::default()).unwrap();
    let app = router(AppState::new(ingest, read, None, auth));
    let lis = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", lis.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(lis, app).await.unwrap() });

    let b = base.clone();
    tokio::task::spawn_blocking(move || {
        let base = b;
        let p = http(&base, "POST", "/api/v1/projects", r#"{"name": "pipe"}"#);
        let (project, token) = (p["project"].as_str().unwrap().to_string(), p["token"].as_str().unwrap().to_string());
        let dir = tmp("client");
        let script = dir.join("modgrad_pipe.py");
        let text = match http(&base, "GET", "/pipe.py", "") {
            Value::String(s) => s,
            other => panic!("{other}"),
        };
        assert!(text.contains(&format!("\"{base}\"")), "the URL is filled in");
        std::fs::write(&script, text).unwrap();
        let py = |args: &[&str], stdin: Option<&str>| {
            let mut c = Command::new("python3");
            c.arg(&script).args(args).env("MODGRAD_TOKEN", &token).env_remove("MODGRAD_URL").stdout(Stdio::piped()).stderr(Stdio::piped());
            c.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() });
            let mut ch = c.spawn().unwrap();
            if let Some(s) = stdin {
                use std::io::Write;
                ch.stdin.take().unwrap().write_all(s.as_bytes()).unwrap();
            }
            ch.wait_with_output().unwrap()
        };
        let summary = |run: &str| http(&base, "GET", &format!("/api/v1/runs/{project}/{run}/summary"), "");

        // wrap: a crashing child; its output (stdout and stderr) is echoed and parsed, its code kept
        let out = py(&["--every", "0.5", "crash", "--", "python3", "-c", "import sys; print('step 1 loss 2.0'); print('step 2 loss 1.0', file=sys.stderr); sys.exit(3)"], None);
        assert_eq!(out.status.code(), Some(3), "{}", String::from_utf8_lossy(&out.stderr));
        assert!(String::from_utf8_lossy(&out.stdout).contains("step 2 loss 1.0"));
        let s = summary("crash");
        assert_eq!((s["finished"].clone(), s["summary"]["exit_code"].clone()), (Value::Bool(true), Value::from(3)), "{s}");
        let h = http(&base, "GET", &format!("/api/v1/runs/{project}/crash/history"), "");
        assert_eq!(h["steps"], serde_json::json!([1, 2]), "{h}");

        // wrap: a clean child
        let out = py(&["ok", "--", "python3", "-c", "print('step 1 loss 1')"], None);
        assert_eq!(out.status.code(), Some(0));
        assert_eq!(summary("ok")["summary"]["exit_code"], Value::from(0));

        // pipe: stdin, finished at EOF, no exit code
        let out = py(&["piped"], Some("step 1 loss 1\nstep 2 loss 0.5\n"));
        assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
        let s = summary("piped");
        assert_eq!(s["finished"], Value::Bool(true), "{s}");
        assert!(s["summary"].get("exit_code").is_none_or(Value::is_null), "{s}");
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}
