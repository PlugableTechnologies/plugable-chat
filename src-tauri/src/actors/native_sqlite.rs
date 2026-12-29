//! SQLite sources read inside the app.
//!
//! The MCP Database Toolbox is an unsigned third-party program. Windows Smart App Control refuses to
//! start it (os error 4551) on a clean Windows 11 install, which took every SQLite file down with it
//! (rc3, Bob). The app is signed and already links SQLite, so a local file needs no second program.
//!
//! Stored settings keep their toolbox shape (`--tools-file x.yaml`), so existing connections carry
//! over and an older build can still read them. A hand-written tools file that does more than name
//! one SQLite database stays with the toolbox.

use crate::settings::{is_embedded_demo_source, DatabaseSourceConfig, SupportedDatabaseKind, Transport};
use rusqlite::{types::ValueRef, Connection, OpenFlags};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A whole table does not fit in a model's context. Failing tells the model to narrow the query;
/// cutting the rows would let it present a partial result as complete.
const MAX_ROWS: usize = 10_000;
const QUERY_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SqliteRoute {
    /// Served by an external program or another database.
    External,
    /// Read by the app from this file.
    File(PathBuf),
    /// A SQLite source that names no usable file; the text says what to do.
    Incomplete(String),
}

pub fn route(source: &DatabaseSourceConfig) -> SqliteRoute {
    if source.kind != SupportedDatabaseKind::Sqlite || source.transport != Transport::Stdio {
        return SqliteRoute::External;
    }
    if is_embedded_demo_source(&source.id) {
        return match crate::settings::find_sample_data_dir() {
            Some(dir) => SqliteRoute::File(dir.join(crate::settings::SAMPLE_DATABASE)),
            None => SqliteRoute::Incomplete(
                crate::settings::demo_data_problem().unwrap_or_else(|| "The sample database was not found.".into()),
            ),
        };
    }
    if let Some(path) = source.env.get("SQLITE_DATABASE").filter(|p| !p.trim().is_empty()) {
        return SqliteRoute::File(PathBuf::from(path));
    }
    if source.args.iter().all(|a| a.trim().is_empty() || a == "--stdio") {
        return SqliteRoute::Incomplete(
            "No database file is chosen. Use Sources > Open SQLite file, or remove this source.".into(),
        );
    }
    let Some(tools_file) = flag_value(&source.args, "--tools-file") else {
        return SqliteRoute::External;
    };
    match std::fs::read_to_string(tools_file) {
        Ok(yaml) => single_sqlite_database(&yaml).map_or(SqliteRoute::External, SqliteRoute::File),
        Err(e) => SqliteRoute::Incomplete(format!(
            "The connection file {tools_file} could not be read ({e}). Open the SQLite file again in Sources."
        )),
    }
}

pub fn is_native(source: &DatabaseSourceConfig) -> bool {
    route(source) != SqliteRoute::External
}

fn flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter().enumerate().find_map(|(i, arg)| {
        if arg == flag {
            args.get(i + 1).map(String::as_str)
        } else {
            arg.strip_prefix(flag)?.strip_prefix('=')
        }
    })
}

/// The database path of a tools file that names exactly one SQLite database.
fn single_sqlite_database(yaml: &str) -> Option<PathBuf> {
    // Only the `sources:` block matters; the tools below it have a `kind:` of their own.
    let block: Vec<&str> = yaml
        .lines()
        .skip_while(|l| l.trim_end() != "sources:")
        .skip(1)
        .take_while(|l| l.is_empty() || l.starts_with([' ', '#']))
        .map(str::trim)
        .collect();
    let mut kinds = block.iter().filter_map(|l| l.strip_prefix("kind:"));
    if kinds.next()?.trim() != "sqlite" || kinds.next().is_some() {
        return None;
    }
    // The app offers one tool, "run this SQL". Any other tool in the file is the user's own work.
    let own_tools = yaml
        .lines()
        .skip_while(|l| l.trim_end() != "tools:")
        .skip(1)
        .take_while(|l| l.is_empty() || l.starts_with([' ', '#']))
        .filter_map(|l| l.trim().strip_prefix("kind:"))
        .any(|kind| !matches!(kind.trim(), "sqlite-sql" | "sqlite-execute-sql"))
        || yaml.lines().filter_map(|l| l.trim().strip_prefix("statement:")).any(|s| !s.contains("{{.sql}}"));
    if own_tools {
        return None;
    }
    let mut databases = block.iter().filter_map(|l| l.strip_prefix("database:"));
    let raw = databases.next()?.trim();
    if databases.next().is_some() {
        return None;
    }
    let value = match serde_json::Deserializer::from_str(raw).into_iter::<String>().next() {
        Some(Ok(quoted)) => quoted,
        _ => raw.split(" #").next().unwrap_or(raw).trim().trim_matches('\'').to_string(),
    };
    // The toolbox fills in environment variables; the app does not.
    if value.contains("${") {
        return None;
    }
    if value.starts_with("file:") {
        return reqwest::Url::parse(&value).ok()?.to_file_path().ok();
    }
    (!value.is_empty()).then(|| PathBuf::from(value))
}

fn open(path: &Path) -> Result<Connection, String> {
    // Without this, SQLite reports a moved file as "unable to open database file".
    if !path.is_file() {
        return Err(format!("The database file {} was not found. It may have been moved or deleted.", path.display()));
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(()))
        .map_err(|e| format!("{} is not a readable SQLite database: {e}", path.display()))?;
    Ok(conn)
}

pub async fn probe(path: PathBuf) -> Result<(), String> {
    tokio::task::spawn_blocking(move || open(&path).map(|_| ())).await.map_err(|e| e.to_string())?
}

/// Every enabled source the app reads itself and cannot read right now, with the reason.
pub async fn unreadable(sources: &[DatabaseSourceConfig]) -> std::collections::HashMap<String, String> {
    let mut problems = std::collections::HashMap::new();
    for source in sources.iter().filter(|s| s.enabled) {
        let problem = match route(source) {
            SqliteRoute::External => None,
            SqliteRoute::File(path) => probe(path).await.err(),
            SqliteRoute::Incomplete(problem) => Some(problem),
        };
        if let Some(problem) = problem {
            problems.insert(source.id.clone(), problem);
        }
    }
    problems
}

/// Run one read-only query. The reply has the toolbox's `columns` + `rows` shape.
pub async fn query(path: PathBuf, sql: String) -> Result<Value, String> {
    query_with_timeout(path, sql, QUERY_TIMEOUT).await
}

async fn query_with_timeout(path: PathBuf, sql: String, limit: Duration) -> Result<Value, String> {
    super::read_query::check_tool("sqlite-sql", &json!({ "sql": sql }))?;
    let (handle_tx, handle_rx) = tokio::sync::oneshot::channel();
    let mut work = tokio::task::spawn_blocking(move || {
        let conn = open(&path)?;
        let _ = handle_tx.send(conn.get_interrupt_handle());
        read_rows(&conn, &sql)
    });
    match tokio::time::timeout(limit, &mut work).await {
        Ok(result) => result.map_err(|e| e.to_string())?,
        Err(_) => {
            // A blocking thread cannot be dropped, so SQLite itself has to stop.
            if let Ok(handle) = handle_rx.await {
                handle.interrupt();
            }
            let _ = work.await;
            Err(format!("The query took longer than {} seconds and was stopped. Ask for less data.", limit.as_secs()))
        }
    }
}

fn read_rows(conn: &Connection, sql: &str) -> Result<Value, String> {
    let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
    let columns: Vec<String> = stmt.column_names().into_iter().map(String::from).collect();
    let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        if out.len() == MAX_ROWS {
            return Err(format!("The query returns more than {MAX_ROWS} rows. Add a filter, a LIMIT or an aggregate."));
        }
        // Arrays, not objects: two joined tables often both have a `name`, and an object keeps only one.
        let values = (0..columns.len())
            .map(|i| row.get_ref(i).map(to_json).map_err(|e| e.to_string()))
            .collect::<Result<Vec<_>, _>>()?;
        out.push(Value::Array(values));
    }
    Ok(json!({ "columns": columns, "rows": out }))
}

fn to_json(value: ValueRef<'_>) -> Value {
    match value {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => json!(i),
        ValueRef::Real(f) => json!(f),
        ValueRef::Text(t) => Value::String(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Blob(b) => Value::String(format!("<{} bytes>", b.len())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(args: &[&str]) -> DatabaseSourceConfig {
        let mut s = DatabaseSourceConfig::new("books".into(), "Books".into(), SupportedDatabaseKind::Sqlite);
        s.enabled = true;
        s.args = args.iter().map(|a| a.to_string()).collect();
        s
    }

    fn books(dir: &Path) -> PathBuf {
        let path = dir.join("fixture #1.db");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE books (title TEXT, price INTEGER, note TEXT); INSERT INTO books VALUES ('Ä', 12, NULL), ('b', 5, 'x');",
        )
        .unwrap();
        path
    }

    #[test]
    fn a_tools_file_naming_one_sqlite_database_is_read_by_the_app() {
        let dir = tempfile::tempdir().unwrap();
        let db = books(dir.path());
        let mut uri = reqwest::Url::from_file_path(&db).unwrap();
        uri.set_query(Some("mode=ro"));
        let yaml = dir.path().join("a.yaml");
        std::fs::write(&yaml, format!("sources:\n  local:\n    kind: sqlite\n    database: \"{uri}\"\ntools:\n  sqlite-sql:\n    kind: sqlite-sql\n")).unwrap();
        assert_eq!(route(&source(&["--tools-file", yaml.to_str().unwrap(), "--stdio"])), SqliteRoute::File(db));
    }

    #[test]
    fn a_tools_file_with_other_sources_stays_with_the_toolbox() {
        let two = "sources:\n  a:\n    kind: sqlite\n    database: a.db\n  b:\n    kind: postgres\n    database: b\n";
        assert_eq!(single_sqlite_database(two), None);
        assert_eq!(single_sqlite_database("sources:\n  a:\n    kind: sqlite\n    database: 'a b.db'\n"), Some("a b.db".into()));
        let one = "sources:\n  a:\n    kind: sqlite\n    database: a.db # mine\n";
        assert_eq!(single_sqlite_database(one), Some("a.db".into()));
        assert_eq!(single_sqlite_database(&format!("{one}tools:\n  top:\n    kind: sqlite-sql\n    statement: SELECT 1\n")), None);
        assert_eq!(single_sqlite_database(&one.replace("a.db", "${DB}")), None);
    }

    #[test]
    fn a_source_with_no_file_says_so_instead_of_starting_a_program() {
        // rc3 (Pat): "New sqlite Source" had no file and a Homebrew path, and failed on the path.
        let mut s = source(&[]);
        s.command = Some("/opt/homebrew/bin/toolbox".into());
        assert!(matches!(route(&s), SqliteRoute::Incomplete(m) if m.contains("No database file is chosen")));
        assert!(matches!(route(&source(&["--tools-file", "/missing.yaml"])), SqliteRoute::Incomplete(_)));
        s.kind = SupportedDatabaseKind::Postgres;
        assert_eq!(route(&s), SqliteRoute::External);
    }

    #[tokio::test]
    async fn queries_return_typed_values_and_cannot_write() {
        let dir = tempfile::tempdir().unwrap();
        let db = books(dir.path());
        let reply = query(db.clone(), "SELECT title, price, note FROM books ORDER BY price DESC".into()).await.unwrap();
        assert_eq!(reply["columns"], json!(["title", "price", "note"]));
        assert_eq!(reply["rows"][0], json!(["Ä", 12, null]));
        let same_name = query(db.clone(), "SELECT a.title, b.title FROM books a JOIN books b ON a.price > b.price".into()).await.unwrap();
        assert_eq!(same_name["rows"][0], json!(["Ä", "b"]));
        assert!(query(db.clone(), "DELETE FROM books".into()).await.is_err());
        assert!(open(&db).unwrap().execute("DELETE FROM books", []).is_err());
        assert!(query(db, "PRAGMA table_info('books')".into()).await.unwrap()["rows"][1][1] == "price");
    }

    #[tokio::test]
    async fn a_missing_or_foreign_file_and_a_huge_result_are_explained() {
        let dir = tempfile::tempdir().unwrap();
        assert!(probe(dir.path().join("gone.db")).await.unwrap_err().contains("was not found"));
        let text = dir.path().join("notes.db");
        std::fs::write(&text, "this is not a database, only text that is long enough to be read as a header").unwrap();
        assert!(probe(text).await.unwrap_err().contains("not a readable SQLite database"));
        let sql = "WITH d AS (SELECT 1 AS n UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4 UNION ALL SELECT 5) SELECT a.n FROM d a, d b, d c, d e, d f, d g";
        assert!(query(books(dir.path()), sql.into()).await.unwrap_err().contains("more than 10000 rows"));
    }

    #[tokio::test]
    async fn a_file_moved_after_it_was_connected_is_noticed() {
        let dir = tempfile::tempdir().unwrap();
        let db = books(dir.path());
        let s = crate::settings::sqlite_file_source("b", db.to_str().unwrap());
        assert!(unreadable(std::slice::from_ref(&s)).await.is_empty());
        std::fs::rename(&db, dir.path().join("moved.db")).unwrap();
        assert!(unreadable(&[s]).await["b"].contains("was not found"));
    }

    #[tokio::test]
    async fn a_runaway_query_is_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let sql = "WITH RECURSIVE t AS (SELECT 1 AS n UNION ALL SELECT n + 1 FROM t) SELECT count(*) FROM t";
        let error = query_with_timeout(books(dir.path()), sql.into(), Duration::from_millis(200)).await.unwrap_err();
        assert!(error.contains("was stopped"), "{error}");
    }
}
