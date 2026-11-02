//! The metadata store: the auth [`crate::auth::Db`] (accounts, credentials,
//! tokens, project ownership, sessions) in SQLite (`<root>/.obs-meta.sqlite`,
//! WAL, mode 0600), replacing the whole-file rewrite of `.obs-auth.json`.
//!
//! The in-memory `Db` stays the working copy; this module only persists it.
//! Each persisted section is a table of `(key, json value)` rows in one
//! `kv(tbl, key, val)` table, and a persist writes only the rows that changed
//! since the last one (a shadow copy of what is on disk), in one transaction.
//! So a sign-in touches one session row, not the whole store, and a crash
//! leaves either the old or the new state.
//!
//! The rows are exactly the sections of the v2 JSON document (`version`,
//! `runs`, `projects`, ...), so loading builds that document and goes
//! through the same loader as the JSON file; an existing `.obs-auth.json` is
//! imported once and renamed to `.obs-auth.json.migrated` (kept, never read
//! again).

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The SQLite file under the server root.
pub const META_FILE: &str = ".obs-meta.sqlite";

fn sql(e: rusqlite::Error) -> io::Error {
    io::Error::other(format!("{META_FILE}: {e}"))
}

pub struct Meta {
    conn: Mutex<Connection>,
    /// (section, key) -> the serialized value on disk
    shadow: Mutex<HashMap<(String, String), String>>,
    path: PathBuf,
}

impl Meta {
    /// Open (creating if needed) `<root>/.obs-meta.sqlite`.
    pub fn open(root: &Path) -> io::Result<Meta> {
        let path = root.join(META_FILE);
        let fresh = !path.exists();
        if fresh {
            // create it 0600 before SQLite does, so the WAL and shm files
            // (which SQLite gives the database file's mode) are private too
            create_private(&path)?;
        }
        // private whatever created it (a restore, a copy, an older build)
        #[cfg(unix)]
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
        let conn = Connection::open(&path).map_err(sql)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = FULL;
             CREATE TABLE IF NOT EXISTS kv (tbl TEXT NOT NULL, key TEXT NOT NULL, val TEXT NOT NULL, PRIMARY KEY (tbl, key)) WITHOUT ROWID;",
        )
        .map_err(sql)?;
        Ok(Meta { conn: Mutex::new(conn), shadow: Mutex::default(), path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The stored document (`{"version": n, "<section>": {key: value}}`), or
    /// None when the store is empty.
    pub fn load(&self) -> io::Result<Option<Value>> {
        let conn = self.conn.lock().unwrap();
        let mut st = conn.prepare("SELECT tbl, key, val FROM kv").map_err(sql)?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))).map_err(sql)?;
        let mut doc = Map::new();
        let mut shadow = self.shadow.lock().unwrap();
        shadow.clear();
        for row in rows {
            let (tbl, key, val) = row.map_err(sql)?;
            let v: Value = serde_json::from_str(&val).map_err(|e| io::Error::other(format!("{META_FILE}: {tbl}/{key}: {e}")))?;
            if tbl == "" {
                doc.insert(key.clone(), v);
            } else {
                doc.entry(tbl.clone()).or_insert_with(|| Value::Object(Map::new())).as_object_mut().unwrap().insert(key.clone(), v);
            }
            shadow.insert((tbl, key), val);
        }
        Ok(if doc.is_empty() { None } else { Some(Value::Object(doc)) })
    }

    /// Write `doc` (same shape as [`Meta::load`] returns): rows that changed
    /// are upserted, rows that are gone are deleted, in one transaction.
    pub fn save(&self, doc: &Value) -> io::Result<()> {
        let mut want: HashMap<(String, String), String> = HashMap::new();
        for (k, v) in doc.as_object().into_iter().flatten() {
            match v {
                Value::Object(rows) => {
                    for (key, val) in rows {
                        want.insert((k.clone(), key.clone()), serde_json::to_string(val)?);
                    }
                }
                // a scalar section (`version`) is a row of the "" table
                other => {
                    want.insert((String::new(), k.clone()), serde_json::to_string(other)?);
                }
            }
        }
        let mut shadow = self.shadow.lock().unwrap();
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction().map_err(sql)?;
        {
            let mut up = tx.prepare_cached("INSERT INTO kv (tbl, key, val) VALUES (?1, ?2, ?3) ON CONFLICT (tbl, key) DO UPDATE SET val = excluded.val").map_err(sql)?;
            for ((t, k), v) in &want {
                if shadow.get(&(t.clone(), k.clone())) != Some(v) {
                    up.execute(params![t, k, v]).map_err(sql)?;
                }
            }
            let mut del = tx.prepare_cached("DELETE FROM kv WHERE tbl = ?1 AND key = ?2").map_err(sql)?;
            for (t, k) in shadow.keys() {
                if !want.contains_key(&(t.clone(), k.clone())) {
                    del.execute(params![t, k]).map_err(sql)?;
                }
            }
        }
        tx.commit().map_err(sql)?;
        *shadow = want;
        Ok(())
    }

    /// One stored value (tests, tools).
    pub fn get(&self, tbl: &str, key: &str) -> io::Result<Option<Value>> {
        let conn = self.conn.lock().unwrap();
        let s: Option<String> = conn.query_row("SELECT val FROM kv WHERE tbl = ?1 AND key = ?2", params![tbl, key], |r| r.get(0)).optional().map_err(sql)?;
        Ok(match s {
            Some(s) => Some(serde_json::from_str(&s)?),
            None => None,
        })
    }

    /// A consistent copy of the database at `to` (for backups): `VACUUM INTO`.
    pub fn snapshot(&self, to: &Path) -> io::Result<()> {
        let conn = self.conn.lock().unwrap();
        if !to.exists() {
            create_private(to)?;
            std::fs::remove_file(to)?; // VACUUM INTO wants no file; the mode below is what counts
        }
        conn.execute("VACUUM INTO ?1", params![to.to_string_lossy()]).map_err(sql)?;
        #[cfg(unix)]
        std::fs::set_permissions(to, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
        Ok(())
    }
}

fn create_private(path: &Path) -> io::Result<()> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(path).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("obs-meta-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn saves_diffs_and_reloads() {
        let d = tmp("diff");
        let m = Meta::open(&d).unwrap();
        assert_eq!(m.load().unwrap(), None);
        let a = json!({"version": 2, "runs": {"p/a": "h1", "p/b": null}, "owned": {"p": {"owner": "acct_x"}}});
        m.save(&a).unwrap();
        let b = json!({"version": 2, "runs": {"p/a": "h2"}, "owned": {"p": {"owner": "acct_x"}}});
        m.save(&b).unwrap();
        drop(m);
        let m = Meta::open(&d).unwrap();
        assert_eq!(m.load().unwrap(), Some(b));
        assert_eq!(m.get("runs", "p/b").unwrap(), None, "a removed row is deleted");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(m.path()).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let snap = d.join("snap.sqlite");
        m.snapshot(&snap).unwrap();
        assert!(std::fs::metadata(&snap).unwrap().len() > 0);
        let _ = std::fs::remove_dir_all(&d);
    }
}
