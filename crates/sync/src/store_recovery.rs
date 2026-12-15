use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use rusqlite::types::Value;
use rusqlite::{Connection, OpenFlags};

const KEEP_CORRUPT: usize = 3;
const SYNC_QUICK_CHECK_MAX_BYTES: u64 = 32 * 1024 * 1024;
const CHECK_MAX_BYTES: u64 = 1024 * 1024 * 1024;

static CORRUPTION_SEEN: AtomicBool = AtomicBool::new(false);

pub fn corruption_seen() -> bool {
    CORRUPTION_SEEN.load(Ordering::SeqCst)
}

pub(crate) fn note_error(err: &rusqlite::Error) {
    if is_corruption(err) && !CORRUPTION_SEEN.swap(true, Ordering::SeqCst) {
        tracing::error!(%err, "docs store: the database reports corruption");
    }
}

pub(crate) fn is_corruption(err: &rusqlite::Error) -> bool {
    matches!(
        err.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)
    )
}

pub fn marker_path(store: &Path) -> PathBuf {
    let mut name = store.as_os_str().to_owned();
    name.push(".check");
    name.into()
}

/// Present while a client that defers its integrity check is active; left
/// behind by a crash. See `DocsStore::open_deferring_check`.
pub fn running_marker_path(store: &Path) -> PathBuf {
    let mut name = store.as_os_str().to_owned();
    name.push(".running");
    name.into()
}

pub fn request_check(store: &Path) {
    let _ = std::fs::write(marker_path(store), b"corruption reported while running\n");
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recovery {
    pub reason: String,
    pub kept_at: PathBuf,
    pub salvaged_rows: usize,
    pub damaged_tables: Vec<String>,
}

pub(crate) struct DamageCheck {
    pub reason: Option<String>,
    pub deferred_check: bool,
}

pub(crate) fn damage(path: &Path) -> DamageCheck {
    damage_impl(path, true)
}

pub(crate) fn damage_background(path: &Path) -> Option<String> {
    damage_impl(path, false).reason
}

fn damage_impl(path: &Path, defer_large: bool) -> DamageCheck {
    let marker = marker_path(path);
    let asked = marker.exists();
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if !asked && size > CHECK_MAX_BYTES {
        tracing::info!(size, "docs store: too large to check; skipped");
        return DamageCheck {
            reason: None,
            deferred_check: false,
        };
    }
    if defer_large && !asked && size > SYNC_QUICK_CHECK_MAX_BYTES {
        let probe = (|| -> Result<(), rusqlite::Error> {
            let conn = Connection::open(path)?;
            conn.busy_timeout(std::time::Duration::from_secs(5))?;
            let _: i64 = conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))?;
            Ok(())
        })();
        return match probe {
            Ok(()) => DamageCheck {
                reason: None,
                deferred_check: true,
            },
            Err(err) if is_corruption(&err) => DamageCheck {
                reason: Some(err.to_string()),
                deferred_check: false,
            },
            Err(err) => {
                tracing::warn!(%err, "docs store: couldn't probe large database at open");
                DamageCheck {
                    reason: None,
                    deferred_check: true,
                }
            }
        };
    }
    let verdict = (|| -> Result<Option<String>, rusqlite::Error> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let pragma = if asked { "PRAGMA integrity_check(20)" } else { "PRAGMA quick_check(20)" };
        let mut stmt = conn.prepare(pragma)?;
        let lines: Vec<String> = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<_, _>>()?;
        Ok((lines != ["ok"]).then(|| lines.join("; ")))
    })();
    let found = match verdict {
        Ok(found) => found,
        Err(err) if is_corruption(&err) => Some(err.to_string()),
        Err(err) => {
            tracing::warn!(%err, "docs store: couldn't check the database at open");
            None
        }
    };
    if found.is_none() && asked {
        let _ = std::fs::remove_file(&marker);
    }
    DamageCheck {
        reason: found,
        deferred_check: false,
    }
}

pub(crate) fn run_deferred_quick_check(conn: &Connection, path: &Path) -> bool {
    let verdict = (|| -> Result<Option<String>, rusqlite::Error> {
        let mut stmt = conn.prepare("PRAGMA quick_check(20)")?;
        let lines: Vec<String> = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<_, _>>()?;
        Ok((lines != ["ok"]).then(|| lines.join("; ")))
    })();
    match verdict {
        Ok(None) => true,
        Ok(Some(reason)) => {
            tracing::error!(%reason, path = %path.display(), "docs store: background quick_check found corruption");
            CORRUPTION_SEEN.store(true, Ordering::SeqCst);
            request_check(path);
            true
        }
        Err(err) if is_corruption(&err) => {
            note_error(&err);
            request_check(path);
            true
        }
        Err(err) => {
            tracing::debug!(%err, "docs store: deferred quick_check yielded");
            false
        }
    }
}

pub(crate) fn quarantine(path: &Path) -> std::io::Result<PathBuf> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let stamp = crate::store::now_millis();
    let kept = dir.join(format!("docs-corrupt-{stamp}.sqlite3"));
    for suffix in ["-wal", "-shm", ""] {
        let from = with_suffix(path, suffix);
        if from.exists() {
            std::fs::rename(&from, with_suffix(&kept, suffix))?;
        }
    }
    let _ = std::fs::remove_file(marker_path(path));
    prune_corrupt(dir);
    Ok(kept)
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

fn prune_corrupt(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut kept: Vec<(u64, String)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let stamp = name.strip_prefix("docs-corrupt-")?.strip_suffix(".sqlite3")?;
            Some((stamp.parse().ok()?, name))
        })
        .collect();
    kept.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, name) in kept.into_iter().skip(KEEP_CORRUPT) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(dir.join(format!("{name}{suffix}")));
        }
    }
}

pub(crate) fn salvage(from: &Path, into: &Connection) -> (usize, Vec<String>) {
    let Ok(old) = Connection::open_with_flags(from, OpenFlags::SQLITE_OPEN_READ_ONLY) else {
        return (0, vec!["(unreadable)".into()]);
    };
    let tables: Vec<String> = match old
        .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'")
        .and_then(|mut s| s.query_map([], |r| r.get::<_, String>(0))?.collect())
    {
        Ok(tables) => tables,
        Err(_) => return (0, vec!["(schema)".into()]),
    };
    let mut copied = 0;
    let mut damaged = Vec::new();
    for table in tables {
        if table == "schema_migrations" {
            continue;
        }
        let columns = shared_columns(&old, into, &table);
        if columns.is_empty() {
            continue;
        }
        let list = columns.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(",");
        let marks = vec!["?"; columns.len()].join(",");
        let insert = format!("INSERT OR IGNORE INTO main.\"{table}\" ({list}) VALUES ({marks})");
        let mut whole = true;
        for order in ["ASC", "DESC"] {
            let select = format!("SELECT {list} FROM \"{table}\" ORDER BY rowid {order}");
            let (n, complete) = copy_rows(&old, into, &select, &insert, columns.len());
            copied += n;
            if complete {
                break;
            }
            whole = false;
        }
        if !whole {
            damaged.push(table);
        }
    }
    (copied, damaged)
}

fn shared_columns(old: &Connection, new: &Connection, table: &str) -> Vec<String> {
    let names = |conn: &Connection, schema: &str| -> Vec<String> {
        conn.prepare(&format!("PRAGMA {schema}.table_info(\"{table}\")"))
            .and_then(|mut s| s.query_map([], |r| r.get::<_, String>(1))?.collect())
            .unwrap_or_default()
    };
    let fresh = names(new, "main");
    names(old, "main").into_iter().filter(|c| fresh.contains(c)).collect()
}

fn copy_rows(old: &Connection, new: &Connection, select: &str, insert: &str, width: usize) -> (usize, bool) {
    let Ok(mut read) = old.prepare(select) else {
        return (0, false);
    };
    let Ok(mut write) = new.prepare(insert) else {
        return (0, false);
    };
    let Ok(mut rows) = read.query([]) else {
        return (0, false);
    };
    let mut copied = 0;
    loop {
        match rows.next() {
            Ok(Some(row)) => {
                let values: Result<Vec<Value>, _> = (0..width).map(|i| row.get::<_, Value>(i)).collect();
                let Ok(values) = values else { return (copied, false) };
                if write.execute(rusqlite::params_from_iter(values)).is_ok_and(|n| n > 0) {
                    copied += 1;
                }
            }
            Ok(None) => return (copied, true),
            Err(_) => return (copied, false),
        }
    }
}
