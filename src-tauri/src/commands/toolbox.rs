//! Commands for detecting and installing the MCP Database Toolbox used by the demo database.

use crate::settings::find_toolbox_binary;
use crate::toolbox_install::{install_pinned_toolbox, toolbox_download_spec, TOOLBOX_VERSION};
use serde::Serialize;
use tauri::AppHandle;

#[derive(Debug, Clone, Serialize)]
pub struct ToolboxInstallStatus {
    /// Path of the toolbox the app would use right now, if any.
    pub toolbox_path: Option<String>,
    /// Whether this platform has a pinned download available.
    pub download_supported: bool,
    pub download_size_bytes: Option<u64>,
    pub pinned_version: String,
}

/// Report whether a toolbox binary can be found and whether the app can download one.
#[tauri::command]
pub async fn get_toolbox_install_status() -> ToolboxInstallStatus {
    let spec = toolbox_download_spec();
    ToolboxInstallStatus {
        toolbox_path: find_toolbox_binary(),
        download_supported: spec.is_some(),
        download_size_bytes: spec.map(|s| s.size_bytes),
        pinned_version: TOOLBOX_VERSION.to_string(),
    }
}

/// Download the pinned toolbox, verify its SHA-256, and install it into the app data directory.
/// Emits `toolbox-download-progress` (and the older `toolbox-install-progress`) and returns the
/// installed path. Also runs automatically when a database source that needs it is enabled.
#[tauri::command]
pub async fn install_toolbox(app_handle: AppHandle) -> Result<String, String> {
    install_pinned_toolbox(&app_handle, false)
        .await
        .map(|p| p.to_string_lossy().to_string())
}

#[derive(Serialize)]
pub struct SqlitePreview {
    name: String,
    tables: Vec<String>,
    args: Vec<String>,
}

fn preview_sqlite(path: &std::path::Path, folder: &std::path::Path) -> Result<SqlitePreview, String> {
    let connection = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("Cannot open the selected database: {e}"))?;
    let mut stmt = connection.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY name")
        .map_err(|_| "Choose a readable, unencrypted SQLite database.")?;
    let tables = stmt.query_map([], |row| row.get::<_, String>(0)).map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>,_>>().map_err(|e| e.to_string())?;
    if tables.is_empty() {
        return Err("No tables found. Choose a database containing at least one table.".into());
    }
    let mut uri = reqwest::Url::from_file_path(path).map_err(|_| "Choose a local database file.")?;
    if uri.host().is_some() {
        return Err("Choose a local database file.".into());
    }
    uri.set_query(Some("mode=ro"));
    // JSON quoting is valid YAML and keeps user-controlled filenames out of the template.
    let database = serde_json::to_string(uri.as_str()).map_err(|e| e.to_string())?;
    let yaml = format!(r#"sources:
  local:
    kind: sqlite
    database: {database}
tools:
  sqlite-sql:
    kind: sqlite-sql
    source: local
    description: Read from a local SQLite database
    statement: "{{{{.sql}}}}"
    templateParameters:
      - name: sql
        type: string
        description: Read-only query
"#);
    std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    let config = folder.join(format!("{}.yaml", uuid::Uuid::new_v4()));
    std::fs::write(&config, yaml).map_err(|e| e.to_string())?;
    Ok(SqlitePreview {
        name: path.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
        tables,
        args: vec!["--tools-file".into(), config.to_string_lossy().into_owned(), "--stdio".into()],
    })
}

#[tauri::command]
pub async fn choose_sqlite_source() -> Result<Option<SqlitePreview>, String> {
    let Some(file) = rfd::AsyncFileDialog::new()
        .add_filter("SQLite database", &["db", "sqlite", "sqlite3"]).pick_file().await else {
        return Ok(None);
    };
    let path = file.path().to_owned();
    tokio::task::spawn_blocking(move || preview_sqlite(&path, &crate::paths::get_config_dir().join("sqlite-sources")))
        .await.map_err(|e| e.to_string())?.map(Some)
}

#[cfg(test)]
mod sqlite_tests {
    use super::*;

    #[tokio::test]
    #[ignore = "Requires the MCP Database Toolbox executable on PATH"]
    async fn live_sqlite_toolbox_discovers_and_reads_an_isolated_database() {
        use crate::actors::mcp_host_actor::McpToolRouterActor;
        use crate::protocol::McpHostMsg;
        use crate::settings::McpServerConfig;
        use tokio::sync::{mpsc, oneshot};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture #1.db");
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE books (price INTEGER); INSERT INTO books VALUES (12),(5);").unwrap();
        drop(db);
        let preview = preview_sqlite(&path, dir.path()).unwrap();
        let mut config = McpServerConfig::new("books".into(), "Books".into());
        config.enabled = true;
        config.command = Some("toolbox".into());
        config.args = preview.args;
        config.request_timeout_secs = Some(15);
        let (tx, rx) = mpsc::channel(4);
        let actor = tokio::spawn(McpToolRouterActor::new(rx).run());
        let (respond_to, result) = oneshot::channel();
        tx.send(McpHostMsg::RefreshServer { config, respond_to }).await.unwrap();
        assert!(result.await.unwrap().unwrap().iter().any(|t| t.name == "sqlite-sql"));
        for (query, should_fail) in [
            ("SELECT sum(price) AS total FROM books", false),
            ("DELETE FROM books", true),
            ("SELECT sum(price) AS total FROM books", false),
        ] {
            let (respond_to, result) = oneshot::channel();
            tx.send(McpHostMsg::ExecuteTool {
                server_id:"books".into(), tool_name:"sqlite-sql".into(),
                arguments: serde_json::json!({"sql":query}), respond_to
            }).await.unwrap();
            let reply = result.await.unwrap();
            if should_fail {
                assert!(reply.as_ref().map(|r| r.is_error).unwrap_or(true), "{reply:?}");
            } else {
                let reply = reply.unwrap();
                assert!(!reply.is_error, "{reply:?}");
                assert!(crate::tool_execution::mcp_result_text(&reply).contains("17"), "{reply:?}");
            }
        }
        drop(tx);
        actor.await.unwrap();
    }

    #[test]
    fn preview_requires_real_tables_and_the_generated_uri_cannot_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book #1.db");
        assert!(preview_sqlite(&path, dir.path()).is_err());
        assert!(!path.exists());
        let db = rusqlite::Connection::open(&path).unwrap();
        assert!(preview_sqlite(&path, dir.path()).is_err());
        db.execute("CREATE TABLE books (title TEXT)", []).unwrap();
        drop(db);
        let preview = preview_sqlite(&path, dir.path()).unwrap();
        assert_eq!(preview.tables, vec!["books"]);
        let yaml = std::fs::read_to_string(&preview.args[1]).unwrap();
        let uri: String = serde_json::from_str(yaml.lines().find_map(|line| line.trim().strip_prefix("database: ")).unwrap()).unwrap();
        let db = rusqlite::Connection::open(uri).unwrap();
        assert_eq!(db.query_row("SELECT COUNT(*) FROM books", [], |r| r.get::<_,i32>(0)).unwrap(), 0);
        assert!(db.execute("DROP TABLE books", []).is_err());
    }
}

#[tauri::command]
pub fn prepare_chicago_sample() -> crate::settings::DatabaseSourceConfig {
    crate::settings::default_demo_database_source()
}
