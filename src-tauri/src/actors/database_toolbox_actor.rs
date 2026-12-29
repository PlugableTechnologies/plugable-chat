//! Database Toolbox Actor - manages Google MCP Database Toolbox process lifecycle
//!
//! This actor handles:
//! - Spawning/stopping the Toolbox binary
//! - Connecting via SSE transport to the Toolbox server
//! - Routing schema discovery and SQL execution requests through MCP
//! - Caching discovered schemas for embedding

use crate::actors::mcp_host_actor::McpTool;
use crate::actors::native_sqlite::{self, SqliteRoute};
use crate::protocol::McpHostMsg;
use crate::settings::{
    CachedColumnSchema, CachedTableSchema, DatabaseSourceConfig, DatabaseToolboxConfig, McpServerConfig,
    SupportedDatabaseKind,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use std::sync::Arc;
use tokio::sync::{mpsc, oneshot, RwLock};

/// Messages for the Database Toolbox Actor
#[derive(Debug)]
pub enum DatabaseToolboxMsg {
    /// Start the Toolbox process
    Start {
        config: DatabaseToolboxConfig,
        reply_to: oneshot::Sender<Result<(), String>>,
    },
    /// Stop the Toolbox process
    Stop {
        reply_to: oneshot::Sender<Result<(), String>>,
    },
    /// Get the current status
    GetStatus {
        reply_to: oneshot::Sender<ToolboxStatus>,
    },
    /// Enumerate datasets/schemas for a source
    EnumerateSchemas {
        source_id: String,
        reply_to: oneshot::Sender<Result<Vec<String>, String>>,
    },
    /// Enumerate tables in a dataset/schema
    EnumerateTables {
        source_id: String,
        dataset_or_schema: String,
        reply_to: oneshot::Sender<Result<Vec<String>, String>>,
    },
    /// Get detailed table info (columns, keys, etc.)
    GetTableInfo {
        source_id: String,
        fully_qualified_table: String,
        reply_to: oneshot::Sender<Result<CachedTableSchema, String>>,
    },
    /// Execute SQL query
    ExecuteSql {
        source_id: String,
        sql: String,
        parameters: Vec<Value>,
        reply_to: oneshot::Sender<Result<SqlExecutionResult, String>>,
    },
    /// Test connection to a source
    TestConnection {
        source: DatabaseSourceConfig,
        reply_to: oneshot::Sender<Result<(), String>>,
    },
}

/// Status of the Toolbox process
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolboxStatus {
    pub running: bool,
    pub connected_sources: Vec<String>,
    pub error: Option<String>,
    /// Why each enabled source that is not connected failed, by source id.
    #[serde(default)]
    pub source_errors: std::collections::HashMap<String, String>,
}

impl Default for ToolboxStatus {
    fn default() -> Self {
        Self {
            running: false,
            connected_sources: Vec::new(),
            error: None,
            source_errors: Default::default(),
        }
    }
}

/// Result from SQL execution
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SqlExecutionResult {
    pub success: bool,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    pub row_count: usize,
    pub error: Option<String>,
}

/// Shared reference to the Database Toolbox Actor state
pub type SharedDatabaseToolboxState = Arc<RwLock<DatabaseToolboxState>>;

/// State for the Database Toolbox Actor
pub struct DatabaseToolboxState {
    pub config: Option<DatabaseToolboxConfig>,
    pub status: ToolboxStatus,
}

impl Default for DatabaseToolboxState {
    fn default() -> Self {
        Self {
            config: None,
            status: ToolboxStatus::default(),
        }
    }
}

/// Database Toolbox Actor
pub struct DatabaseToolboxActor {
    rx: mpsc::Receiver<DatabaseToolboxMsg>,
    state: SharedDatabaseToolboxState,
    mcp_host_tx: mpsc::Sender<McpHostMsg>,
}

impl DatabaseToolboxActor {
    fn sanitize_identifier(&self, value: &str) -> String {
        let trimmed = value.trim();
        trimmed.trim_matches('"').trim_matches('\'').to_string()
    }

    /// Create a new Database Toolbox Actor
    pub fn new(
        rx: mpsc::Receiver<DatabaseToolboxMsg>,
        state: SharedDatabaseToolboxState,
        mcp_host_tx: mpsc::Sender<McpHostMsg>,
    ) -> Self {
        Self {
            rx,
            state,
            mcp_host_tx,
        }
    }

    /// Run the actor's message loop
    pub async fn run(mut self) {

        while let Some(msg) = self.rx.recv().await {
            match msg {
                DatabaseToolboxMsg::Start { config, reply_to } => {
                    let result = self.start_toolbox(config).await;
                    let _ = reply_to.send(result);
                }
                DatabaseToolboxMsg::Stop { reply_to } => {
                    let result = self.stop_toolbox().await;
                    let _ = reply_to.send(result);
                }
                DatabaseToolboxMsg::GetStatus { reply_to } => {
                    let status = self.state.read().await.status.clone();
                    let _ = reply_to.send(status);
                }
                DatabaseToolboxMsg::EnumerateSchemas {
                    source_id,
                    reply_to,
                } => {
                    let result = self.enumerate_schemas(&source_id).await;
                    let _ = reply_to.send(result);
                }
                DatabaseToolboxMsg::EnumerateTables {
                    source_id,
                    dataset_or_schema,
                    reply_to,
                } => {
                    let result = self.enumerate_tables(&source_id, &dataset_or_schema).await;
                    let _ = reply_to.send(result);
                }
                DatabaseToolboxMsg::GetTableInfo {
                    source_id,
                    fully_qualified_table,
                    reply_to,
                } => {
                    let result = self.get_table_info(&source_id, &fully_qualified_table).await;
                    let _ = reply_to.send(result);
                }
                DatabaseToolboxMsg::ExecuteSql {
                    source_id,
                    sql,
                    parameters,
                    reply_to,
                } => {
                    let result = self.sql_select(&source_id, &sql, &parameters).await;
                    let _ = reply_to.send(result);
                }
                DatabaseToolboxMsg::TestConnection { source, reply_to } => {
                    let result = self.test_connection(&source).await;
                    let _ = reply_to.send(result);
                }
            }
        }

        // Cleanup on shutdown
        let _ = self.stop_toolbox().await;

        println!("[DatabaseToolboxActor] Stopped");
    }

    /// Connect the enabled sources. One source that cannot start must not take the others down
    /// (rc3, Pat), so this fails only when none connected; the rest is in `status.source_errors`.
    async fn start_toolbox(&mut self, config: DatabaseToolboxConfig) -> Result<(), String> {
        let mut source_errors = std::collections::HashMap::new();
        source_errors.extend(native_sqlite::unreadable(&config.sources).await);

        // Build the list of sources to sync
        let mut mcp_configs: Vec<McpServerConfig> = config
            .sources
            .iter()
            .map(DatabaseSourceConfig::to_mcp_config)
            .collect();
        // "Off" also stops a program an earlier version of the settings started for the same source.
        config.leave_out_native_sources(&mut mcp_configs);

        // Also include any sources that were in the OLD config but are NOT in the NEW config,
        // marking them as disabled so they are correctly disconnected.
        {
            let state = self.state.read().await;
            if let Some(old_config) = &state.config {
                for old_source in &old_config.sources {
                    if !config.sources.iter().any(|s| s.id == old_source.id) {
                        println!("[DatabaseToolboxActor] Source {} removed, marking for disconnection", old_source.id);
                        let mut mcp_config = old_source.to_mcp_config();
                        mcp_config.enabled = false;
                        mcp_configs.push(mcp_config);
                    }
                }
            }
        }

        let (tx, rx) = oneshot::channel();
        self.mcp_host_tx
            .send(McpHostMsg::SyncEnabledServers {
                configs: mcp_configs,
                respond_to: tx,
            })
            .await
            .map_err(|e| format!("Failed to sync MCP database servers: {}", e))?;

        let results = rx
            .await
            .map_err(|_| "MCP host unavailable while syncing database servers".to_string())?;

        for (id, result) in results {
            let Err(err) = result else { continue };
            let err = if err.contains("No command specified") {
                crate::toolbox_install::TOOLBOX_MISSING_MESSAGE.to_string()
            } else {
                err
            };
            source_errors.insert(id, err);
        }

        let enabled: Vec<&DatabaseSourceConfig> = config.sources.iter().filter(|s| s.enabled).collect();
        let connected_sources: Vec<String> =
            enabled.iter().filter(|s| !source_errors.contains_key(&s.id)).map(|s| s.id.clone()).collect();
        let failed: Vec<String> = enabled
            .iter()
            .filter_map(|s| source_errors.get(&s.id).map(|e| format!("{} ({}): {}", s.name, s.id, e)))
            .collect();
        let error = (!failed.is_empty()).then(|| format!("Failed to connect database sources: {}", failed.join("; ")));
        let nothing_connected = connected_sources.is_empty();

        {
            let mut state = self.state.write().await;
            state.config = Some(config.clone());
            state.status = ToolboxStatus {
                running: !nothing_connected,
                connected_sources,
                error: error.clone(),
                source_errors,
            };
        }
        if let Some(error) = error {
            println!("[DatabaseToolboxActor] {error}");
            if nothing_connected {
                return Err(error);
            }
        }

        println!("[DatabaseToolboxActor] Database MCP servers synced");
        Ok(())
    }

    /// The reply for a SQLite source the app reads itself; `None` for every other source.
    async fn query_native_sqlite(&self, source_id: &str, params: &Value) -> Option<Result<Value, String>> {
        let source = {
            let state = self.state.read().await;
            state.config.as_ref()?.sources.iter().find(|s| s.id == source_id)?.clone()
        };
        let sql = params.get("sql").and_then(Value::as_str).unwrap_or_default().to_string();
        match native_sqlite::route(&source) {
            SqliteRoute::External => None,
            SqliteRoute::File(path) => Some(native_sqlite::query(path, sql).await),
            SqliteRoute::Incomplete(problem) => Some(Err(problem)),
        }
    }

    async fn call_mcp_tool_value(
        &self,
        server_id: &str,
        tool_name: &str,
        params: Value,
    ) -> Result<Value, String> {
        if let Some(reply) = self.query_native_sqlite(server_id, &params).await {
            return reply;
        }
        let (tx, rx) = oneshot::channel();
        self.mcp_host_tx
            .send(McpHostMsg::ExecuteTool {
                server_id: server_id.to_string(),
                tool_name: tool_name.to_string(),
                arguments: params,
                respond_to: tx,
            })
            .await
            .map_err(|e| format!("Failed to send MCP ExecuteTool: {}", e))?;

        let result = rx
            .await
            .map_err(|_| "MCP host unavailable during ExecuteTool".to_string())??;

        if result.is_error {
            let err_msg = result
                .content
                .first()
                .and_then(|c| c.text.clone())
                .unwrap_or_else(|| "MCP tool returned an error".to_string());
            return Err(err_msg);
        }

        // Empty content array is valid - means query returned zero rows
        if result.content.is_empty() {
            return Ok(Value::Array(vec![]));
        }

        if let Some(first) = result.content.first() {
            // If there are multiple text items, treat them as an array.
            // Try to parse each as JSON if possible, otherwise keep as string.
            if result.content.len() > 1 && result.content.iter().all(|c| c.text.is_some()) {
                let items: Vec<Value> = result
                    .content
                    .iter()
                    .filter_map(|c| {
                        c.text.as_ref().map(|t| {
                            serde_json::from_str::<Value>(t).unwrap_or(Value::String(t.clone()))
                        })
                    })
                    .collect();
                return Ok(Value::Array(items));
            }

            if let Some(data) = &first.data {
                if let Ok(val) = serde_json::from_str::<Value>(data) {
                    return Ok(val);
                }
                return Ok(Value::String(data.clone()));
            }
            if let Some(text) = &first.text {
                // Handle NDJSON format (newline-separated JSON objects)
                // Common for SQL result sets from MCP toolbox
                if text.contains('\n') && text.trim_start().starts_with('{') {
                    let lines: Vec<Value> = text
                        .lines()
                        .filter(|line| !line.trim().is_empty())
                        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                        .collect();
                    if !lines.is_empty() {
                        return Ok(Value::Array(lines));
                    }
                }
                // Single JSON value
                if let Ok(val) = serde_json::from_str::<Value>(text) {
                    return Ok(val);
                }
                return Ok(Value::String(text.clone()));
            }
        }

        Err("MCP tool returned no usable content".to_string())
    }

    async fn call_mcp_tool_value_checked(
        &self,
        server_id: &str,
        label: &str,
        candidates: &[&str],
        params: Value,
    ) -> Result<Value, String> {
        if let Some(reply) = self.query_native_sqlite(server_id, &params).await {
            return reply;
        }
        let tools = self.get_tool_catalog(server_id).await?;
        let available: Vec<String> = tools.iter().map(|t| t.name.clone()).collect();

        // Pick the first candidate that exists
        let tool = candidates
            .iter()
            .find_map(|cand| tools.iter().find(|t| t.name == *cand))
            .cloned()
            .ok_or_else(|| {
                format!(
                    "{}: required tool not found. Tried [{}]. Available: [{}]",
                    label,
                    candidates.join(", "),
                    available.join(", ")
                )
            })?;

        // Validate parameters against tool schema
        let (required_params, property_keys) = Self::extract_schema_requirements(tool.input_schema.as_ref());
        let args_obj = params
            .as_object()
            .ok_or_else(|| format!("{}: arguments must be an object", label))?;

        let provided_keys: Vec<String> = args_obj.keys().cloned().collect();
        let missing: Vec<String> = required_params
            .iter()
            .filter(|r| !args_obj.contains_key(*r))
            .cloned()
            .collect();

        let extra: Vec<String> = if property_keys.is_empty() {
            Vec::new()
        } else {
            provided_keys
                .iter()
                .filter(|k| !property_keys.contains(k))
                .cloned()
                .collect()
        };

        if !missing.is_empty() {
            return Err(format!(
                "{}: parameter mismatch for tool '{}'. Missing: [{}]. Extra: [{}]. Required: [{}]. Provided: [{}]. Available tools: [{}]",
                label,
                tool.name,
                missing.join(", "),
                extra.join(", "),
                required_params.join(", "),
                provided_keys.join(", "),
                available.join(", ")
            ));
        }

        if !extra.is_empty() {
            println!(
                "[DatabaseToolboxActor] {}: tool '{}' extra params ignored: [{}] (required: [{}])",
                label,
                tool.name,
                extra.join(", "),
                required_params.join(", ")
            );
        }

        self.call_mcp_tool_value(server_id, &tool.name, params).await
    }

    async fn get_tool_catalog(&self, server_id: &str) -> Result<Vec<McpTool>, String> {
        let (tx, rx) = oneshot::channel();
        self.mcp_host_tx
            .send(McpHostMsg::ListTools {
                server_id: server_id.to_string(),
                respond_to: tx,
            })
            .await
            .map_err(|e| format!("Failed to request tool list: {}", e))?;

        rx.await
            .map_err(|_| "MCP host unavailable while listing tools".to_string())?
    }

    fn extract_schema_requirements(schema: Option<&Value>) -> (Vec<String>, Vec<String>) {
        let mut required = Vec::new();
        let mut properties = Vec::new();
        if let Some(Value::Object(map)) = schema {
            if let Some(Value::Array(reqs)) = map.get("required") {
                for r in reqs {
                    if let Some(s) = r.as_str() {
                        required.push(s.to_string());
                    }
                }
            }
            if let Some(Value::Object(props)) = map.get("properties") {
                properties.extend(props.keys().cloned());
            }
        }
        (required, properties)
    }

    /// Stop all database MCP servers (disconnect)
    async fn stop_toolbox(&mut self) -> Result<(), String> {
        // Off means off, even if the host cannot be reached: with a config left here, SQLite files
        // would still answer queries.
        let old = std::mem::take(&mut *self.state.write().await);
        let configs: Vec<McpServerConfig> = old
            .config
            .iter()
            .flat_map(|c| &c.sources)
            .map(|source| McpServerConfig { enabled: false, ..source.to_mcp_config() })
            .collect();

        if !configs.is_empty() {
            let (tx, rx) = oneshot::channel();
            self.mcp_host_tx
                .send(McpHostMsg::SyncEnabledServers {
                    configs,
                    respond_to: tx,
                })
                .await
                .map_err(|e| format!("Failed to send stop message: {}", e))?;
            let _ = rx
                .await
                .map_err(|_| "MCP host unavailable while stopping database servers".to_string())?;
        }

        println!("[DatabaseToolboxActor] Database MCP servers disconnected");
        Ok(())
    }

    /// Enumerate schemas/datasets for a source
    async fn enumerate_schemas(&self, source_id: &str) -> Result<Vec<String>, String> {
        let source = {
            let state = self.state.read().await;
            let config = state.config.as_ref().ok_or("Toolbox not configured")?;
            config
                .sources
                .iter()
                .find(|s| s.id == source_id)
                .ok_or_else(|| format!("Source not found: {}", source_id))?
                .clone()
        };

        // Call the appropriate enumeration tool based on database kind
        match source.kind {
            SupportedDatabaseKind::Bigquery => {
                let project_id = source
                    .project_id
                    .as_ref()
                    .ok_or("BigQuery source requires project_id")?;

                let response = self
                    .call_mcp_tool_value_checked(
                        &source.id,
                        "list datasets",
                        &[
                            "list_dataset_ids",
                            "bigquery-list-datasets",
                            "bigquery-list-dataset-ids",
                        ],
                        json!({ "project_id": project_id }),
                    )
                    .await?;

                // Parse response to extract dataset IDs
                let datasets = self.parse_list_response(response)?;
                Ok(datasets
                    .into_iter()
                    .map(|d| self.sanitize_identifier(&d))
                    .collect())
            }
            SupportedDatabaseKind::Postgres | SupportedDatabaseKind::Mysql => {
                // Use INFORMATION_SCHEMA query
                let query = match source.kind {
                    SupportedDatabaseKind::Postgres => {
                        "SELECT schema_name FROM information_schema.schemata WHERE schema_name NOT IN ('pg_catalog', 'information_schema')"
                    }
                    SupportedDatabaseKind::Mysql => {
                        "SELECT schema_name FROM information_schema.schemata WHERE schema_name NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys')"
                    }
                    _ => unreachable!(),
                };

                let response = self
                    .call_mcp_tool_value_checked(
                        &source.id,
                        "list schemas",
                        &[source.kind.execute_tool_name()],
                        json!({ "sql": query }),
                    )
                    .await?;

                self.parse_sql_column_response(response, "schema_name")
            }
            SupportedDatabaseKind::Sqlite => {
                // SQLite has a single database, return empty list (tables are at top level)
                Ok(vec!["main".to_string()])
            }
            SupportedDatabaseKind::Spanner => {
                // Spanner: list databases in instance
                let response = self
                    .call_mcp_tool_value_checked(
                        &source.id,
                        "list databases",
                        &["spanner-list-databases"],
                        json!({}),
                    )
                    .await?;

                self.parse_list_response(response)
            }
        }
    }

    /// Enumerate tables in a dataset/schema
    async fn enumerate_tables(
        &self,
        source_id: &str,
        dataset_or_schema: &str,
    ) -> Result<Vec<String>, String> {
        let source = {
            let state = self.state.read().await;
            let config = state.config.as_ref().ok_or("Toolbox not configured")?;
            config
                .sources
                .iter()
                .find(|s| s.id == source_id)
                .ok_or_else(|| format!("Source not found: {}", source_id))?
                .clone()
        };

        match source.kind {
            SupportedDatabaseKind::Bigquery => {
                let project_id = source
                    .project_id
                    .as_ref()
                    .ok_or("BigQuery source requires project_id")?;
                let dataset_clean = self.sanitize_identifier(dataset_or_schema);

                let response = self
                    .call_mcp_tool_value_checked(
                        &source.id,
                        "list tables",
                        &[
                            "list_table_ids",
                            "bigquery-list-table-ids",
                            "bigquery-list-tables",
                        ],
                        json!({
                            // According to MCP docs, list_table_ids expects `dataset` (required) and `project` (optional)
                            "dataset": dataset_clean,
                            "project": project_id,
                        }),
                    )
                    .await?;

                let tables = self.parse_list_response(response)?;
                Ok(tables
                    .into_iter()
                    .map(|t| self.sanitize_identifier(&t))
                    .collect())
            }
            SupportedDatabaseKind::Postgres => {
                let query = format!(
                    "SELECT table_name FROM information_schema.tables WHERE table_schema = '{}'",
                    dataset_or_schema.replace("'", "''")
                );
                let response = self
                    .call_mcp_tool_value_checked(
                        &source.id,
                        "list tables",
                        &["postgres-sql"],
                        json!({ "sql": query }),
                    )
                    .await?;

                self.parse_sql_column_response(response, "table_name")
            }
            SupportedDatabaseKind::Mysql => {
                let query = format!(
                    "SELECT table_name FROM information_schema.tables WHERE table_schema = '{}'",
                    dataset_or_schema.replace("'", "''")
                );
                let response = self
                    .call_mcp_tool_value_checked(
                        &source.id,
                        "list tables",
                        &["mysql-sql"],
                        json!({ "sql": query }),
                    )
                    .await?;

                self.parse_sql_column_response(response, "table_name")
            }
            SupportedDatabaseKind::Sqlite => {
                let response = self
                    .call_mcp_tool_value(
                        &source.id,
                        "sqlite-sql",
                        json!({ "sql": "SELECT name FROM sqlite_master WHERE type='table'" }),
                    )
                    .await?;

                self.parse_sql_column_response(response, "name")
            }
            SupportedDatabaseKind::Spanner => {
                let response = self
                    .call_mcp_tool_value(&source.id, "spanner-list-tables", json!({}))
                    .await?;

                self.parse_list_response(response)
            }
        }
    }

    /// Get detailed table information
    async fn get_table_info(
        &self,
        source_id: &str,
        fully_qualified_table: &str,
    ) -> Result<CachedTableSchema, String> {
        let state = self.state.read().await;
        let config = state.config.as_ref().ok_or("Toolbox not configured")?;

        let source = config
            .sources
            .iter()
            .find(|s| s.id == source_id)
            .ok_or_else(|| format!("Source not found: {}", source_id))?
            .clone();
        drop(state);

        let mut schema = match source.kind {
            SupportedDatabaseKind::Bigquery => {
                let parts: Vec<&str> = fully_qualified_table.split('.').collect();
                if parts.len() < 2 {
                    return Err("BigQuery table must be in format dataset.table or project.dataset.table".to_string());
                }
                
                let (project, dataset, table) = if parts.len() == 3 {
                    (
                        self.sanitize_identifier(parts[0]),
                        self.sanitize_identifier(parts[1]),
                        self.sanitize_identifier(parts[2]),
                    )
                } else {
                    let project = source.project_id.as_ref().ok_or("BigQuery source requires project_id")?.clone();
                    (
                        project,
                        self.sanitize_identifier(parts[0]),
                        self.sanitize_identifier(parts[1]),
                    )
                };

                let response = self
                    .call_mcp_tool_value_checked(
                        &source.id,
                        "get table info",
                        &["get_table_info", "bigquery-get-table-info"],
                        json!({
                            // Per toolbox docs: required dataset/table, optional project
                            "dataset": dataset,
                            "table": table,
                            "project": project,
                        }),
                    )
                    .await?;

                self.parse_bigquery_table_info(&source.id, source.kind, source.get_sql_dialect(), &response)?
            }
            _ => {
                // For other databases, use INFORMATION_SCHEMA
                self.get_table_info_via_information_schema(&source, fully_qualified_table)
                    .await?
            }
        };

        // Enrich columns with special_attributes and top_values
        self.enrich_columns_with_metadata(&mut schema).await;

        Ok(schema)
    }

    /// Enrich columns with special_attributes (from key lists) and top_values (from queries)
    /// 
    /// NOTE: Top values queries are expensive (one SQL query per column). To avoid
    /// overwhelming the MCP server or causing memory issues, we limit:
    /// - Max 20 columns will have top_values queried
    /// - Only query for TEXT/STRING columns (numeric columns rarely benefit from top values)
    /// - Skip columns with names suggesting they are IDs, timestamps, or coordinates
    async fn enrich_columns_with_metadata(&self, schema: &mut CachedTableSchema) {
        const MAX_TOP_VALUES_COLUMNS: usize = 20;
        
        // Build sets for quick lookup
        let primary_keys: std::collections::HashSet<&str> = 
            schema.primary_keys.iter().map(|s| s.as_str()).collect();
        let partition_cols: std::collections::HashSet<&str> = 
            schema.partition_columns.iter().map(|s| s.as_str()).collect();
        let cluster_cols: std::collections::HashSet<&str> = 
            schema.cluster_columns.iter().map(|s| s.as_str()).collect();

        // First pass: set special_attributes for all columns (fast, no queries)
        for column in &mut schema.columns {
            let mut attrs = Vec::new();
            if primary_keys.contains(column.name.as_str()) {
                attrs.push("primary_key".to_string());
            }
            if partition_cols.contains(column.name.as_str()) {
                attrs.push("partition".to_string());
            }
            if cluster_cols.contains(column.name.as_str()) {
                attrs.push("cluster".to_string());
            }
            column.special_attributes = attrs;
        }

        // Helper to check if a column is likely to benefit from top values
        let is_candidate_for_top_values = |col: &CachedColumnSchema| -> bool {
            let name_lower = col.name.to_lowercase();
            let type_lower = col.data_type.to_lowercase();
            
            // Skip columns that are likely IDs, timestamps, coordinates, or numeric aggregates
            let skip_patterns = [
                "_id", "id_", "_key", "_pk", "_fk",
                "timestamp", "created_at", "updated_at", "date_",
                "latitude", "longitude", "_lat", "_lng", "_lon",
                "coordinate", "_x", "_y", "_z",
                "_sum", "_avg", "_count", "_min", "_max", "_mean", "_std",
                "_prev_", "_yoy_", "_mom_", "_qoq_",  // Time-series aggregates
            ];
            
            for pattern in skip_patterns {
                if name_lower.contains(pattern) {
                    return false;
                }
            }
            
            // Prefer text/string columns over numeric
            let is_text = type_lower.contains("string") 
                || type_lower.contains("text") 
                || type_lower.contains("varchar")
                || type_lower.contains("char");
            
            // Include boolean-like columns (often have meaningful top values)
            let is_boolean = type_lower.contains("bool") 
                || name_lower.starts_with("is_") 
                || name_lower.starts_with("has_");
            
            is_text || is_boolean
        };

        // Select columns for top values querying
        let candidates: Vec<usize> = schema
            .columns
            .iter()
            .enumerate()
            .filter(|(_, col)| is_candidate_for_top_values(col))
            .map(|(idx, _)| idx)
            .take(MAX_TOP_VALUES_COLUMNS)
            .collect();

        if candidates.is_empty() {
            println!(
                "[DatabaseToolboxActor] No suitable columns for top_values in {}",
                schema.fully_qualified_name
            );
            return;
        }

        println!(
            "[DatabaseToolboxActor] Querying top_values for {}/{} columns in {} (candidates: {})",
            candidates.len(),
            schema.columns.len(),
            schema.fully_qualified_name,
            candidates.iter()
                .map(|&i| schema.columns[i].name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );

        // Second pass: query top values for selected columns
        for (query_num, &col_idx) in candidates.iter().enumerate() {
            let column = &schema.columns[col_idx];
            let col_name = column.name.clone();
            
            println!(
                "[DatabaseToolboxActor] Top values query {}/{}: {}.{}",
                query_num + 1,
                candidates.len(),
                schema.fully_qualified_name,
                col_name
            );

            match self
                .query_column_top_values(
                    &schema.source_id,
                    &schema.fully_qualified_name,
                    &col_name,
                )
                .await
            {
                Ok(top_vals) => {
                    schema.columns[col_idx].top_values = top_vals;
                }
                Err(e) => {
                    // Log but don't fail - top values are optional
                    println!(
                        "[DatabaseToolboxActor] ⚠️ Could not get top values for {}.{}: {}",
                        schema.fully_qualified_name, col_name, e
                    );
                }
            }
        }
        
        println!(
            "[DatabaseToolboxActor] ✓ Completed top_values enrichment for {}",
            schema.fully_qualified_name
        );
    }

    /// Get table info using INFORMATION_SCHEMA queries
    async fn get_table_info_via_information_schema(
        &self,
        source: &DatabaseSourceConfig,
        fully_qualified_table: &str,
    ) -> Result<CachedTableSchema, String> {
        let (schema_name, table_name) = self.parse_table_name(source.kind, fully_qualified_table)?;

        // Query column information
        let column_query = match source.kind {
            SupportedDatabaseKind::Postgres | SupportedDatabaseKind::Mysql => format!(
                "SELECT column_name, data_type, is_nullable FROM information_schema.columns WHERE table_schema = '{}' AND table_name = '{}' ORDER BY ordinal_position",
                schema_name.replace("'", "''"),
                table_name.replace("'", "''")
            ),
            SupportedDatabaseKind::Sqlite => format!(
                "PRAGMA table_info('{}')",
                table_name.replace("'", "''")
            ),
            _ => return Err(format!("Unsupported database kind for INFORMATION_SCHEMA: {:?}", source.kind)),
        };

        let response = self
            .call_mcp_tool_value_checked(
                &source.id,
                "describe table",
                &[source.kind.execute_tool_name()],
                json!({ "sql": column_query }),
            )
            .await?;

        let columns = self.parse_column_info(source.kind, &response)?;

        Ok(CachedTableSchema {
            fully_qualified_name: fully_qualified_table.to_string(),
            source_id: source.id.clone(),
            kind: source.kind,
            sql_dialect: source.get_sql_dialect().to_string(),
            enabled: true,
            columns,
            primary_keys: Vec::new(), // Would need additional query for PKs
            partition_columns: Vec::new(),
            cluster_columns: Vec::new(),
            description: None,
        })
    }

    /// Execute SQL query
    async fn sql_select(
        &self,
        source_id: &str,
        sql: &str,
        _parameters: &[Value],
    ) -> Result<SqlExecutionResult, String> {
        let (source, config) = {
            let state = self.state.read().await;
            let config = state.config.clone();
            let source = config.as_ref().and_then(|c| {
                c.sources.iter().find(|s| s.id == source_id).cloned()
            });
            (source, config)
        };

        // If not configured, we can't execute. The caller (lib.rs) should ensure_toolbox_running.
        let source = source.ok_or_else(|| {
            if config.is_none() {
                "Toolbox not configured. Please ensure database sources are enabled in settings.".to_string()
            } else {
                format!("Source not found: {}", source_id)
            }
        })?;

        let execute_candidates: Vec<&str> = if source.kind == SupportedDatabaseKind::Bigquery {
            vec!["sql_select", "execute_sql", "bigquery-execute-sql"]
        } else {
            vec![source.kind.execute_tool_name(), "execute_sql"]
        };

        let result = self
            .call_mcp_tool_value_checked(
                &source.id,
                "execute sql",
                &execute_candidates,
                json!({ "sql": sql }),
            )
            .await;

        match result {
            Ok(response) => self.parse_sql_execution_result(&response),
            Err(e) if e.contains("required tool not found") || e.contains("host unavailable") => {
                // Potential connection issue, suggest re-syncing
                println!("[DatabaseToolboxActor] SqlSelect failed with potential connection issue: {}. Suggesting re-initialization.", e);
                Err(format!("Database connection lost for '{}'. Please try refreshing database schemas in settings or check if the database is reachable.", source.name))
            }
            Err(e) => Err(e),
        }
    }

    /// Test connection to a source
    async fn test_connection(&self, source: &DatabaseSourceConfig) -> Result<(), String> {
        // Simple test query
        let test_query = match source.kind {
            SupportedDatabaseKind::Postgres => "SELECT 1 AS test",
            SupportedDatabaseKind::Mysql => "SELECT 1 AS test",
            SupportedDatabaseKind::Sqlite => "SELECT 1 AS test",
            SupportedDatabaseKind::Bigquery => "SELECT 1 AS test",
            SupportedDatabaseKind::Spanner => "SELECT 1 AS test",
        };

        let test_candidates: Vec<&str> = if source.kind == SupportedDatabaseKind::Bigquery {
            vec!["sql_select", "bigquery-execute-sql"]
        } else {
            vec![source.kind.execute_tool_name()]
        };

        self.call_mcp_tool_value_checked(
            &source.id,
            "test connection",
            &test_candidates,
            json!({ "sql": test_query }),
        )
        .await?;

        Ok(())
    }

    /// Query top 3 most common values for a column with percentages
    /// Returns formatted strings like "THEFT (23.5%)"
    pub async fn query_column_top_values(
        &self,
        source_id: &str,
        fully_qualified_table: &str,
        column_name: &str,
    ) -> Result<Vec<String>, String> {
        let source = {
            let state = self.state.read().await;
            let config = state.config.as_ref().ok_or("Toolbox not configured")?;
            config
                .sources
                .iter()
                .find(|s| s.id == source_id)
                .ok_or_else(|| format!("Source not found: {}", source_id))?
                .clone()
        };

        // Build the SQL query based on database kind
        // We use a subquery to get total count, then compute percentage
        let sql = match source.kind {
            SupportedDatabaseKind::Bigquery => format!(
                r#"SELECT `{col}` AS val, COUNT(*) * 100.0 / (SELECT COUNT(*) FROM `{table}`) AS pct
                   FROM `{table}`
                   WHERE `{col}` IS NOT NULL
                   GROUP BY `{col}`
                   ORDER BY COUNT(*) DESC
                   LIMIT 3"#,
                col = column_name,
                table = fully_qualified_table
            ),
            SupportedDatabaseKind::Postgres => format!(
                r#"SELECT "{col}" AS val, COUNT(*) * 100.0 / (SELECT COUNT(*) FROM {table}) AS pct
                   FROM {table}
                   WHERE "{col}" IS NOT NULL
                   GROUP BY "{col}"
                   ORDER BY COUNT(*) DESC
                   LIMIT 3"#,
                col = column_name,
                table = fully_qualified_table
            ),
            SupportedDatabaseKind::Mysql => format!(
                r#"SELECT `{col}` AS val, COUNT(*) * 100.0 / (SELECT COUNT(*) FROM {table}) AS pct
                   FROM {table}
                   WHERE `{col}` IS NOT NULL
                   GROUP BY `{col}`
                   ORDER BY COUNT(*) DESC
                   LIMIT 3"#,
                col = column_name,
                table = fully_qualified_table
            ),
            SupportedDatabaseKind::Sqlite => format!(
                r#"SELECT "{col}" AS val, COUNT(*) * 100.0 / (SELECT COUNT(*) FROM {table}) AS pct
                   FROM {table}
                   WHERE "{col}" IS NOT NULL
                   GROUP BY "{col}"
                   ORDER BY COUNT(*) DESC
                   LIMIT 3"#,
                col = column_name,
                table = fully_qualified_table
            ),
            SupportedDatabaseKind::Spanner => format!(
                r#"SELECT `{col}` AS val, COUNT(*) * 100.0 / (SELECT COUNT(*) FROM {table}) AS pct
                   FROM {table}
                   WHERE `{col}` IS NOT NULL
                   GROUP BY `{col}`
                   ORDER BY COUNT(*) DESC
                   LIMIT 3"#,
                col = column_name,
                table = fully_qualified_table
            ),
        };

        let execute_candidates: Vec<&str> = if source.kind == SupportedDatabaseKind::Bigquery {
            vec!["sql_select", "execute_sql", "bigquery-execute-sql"]
        } else {
            vec![source.kind.execute_tool_name(), "execute_sql"]
        };

        let result = self
            .call_mcp_tool_value_checked(
                &source.id,
                "query top values",
                &execute_candidates,
                json!({ "sql": sql }),
            )
            .await;

        match result {
            Ok(response) => self.parse_top_values_response(&response),
            Err(e) => {
                // Log but don't fail - top values are optional enhancement
                println!(
                    "[DatabaseToolboxActor] Failed to query top values for {}.{}: {}",
                    fully_qualified_table, column_name, e
                );
                Ok(Vec::new())
            }
        }
    }

    /// Parse the response from a top values query into formatted strings
    fn parse_top_values_response(&self, response: &Value) -> Result<Vec<String>, String> {
        let rows: Vec<&Value> = if let Some(arr) = response
            .get("rows")
            .or_else(|| response.get("result"))
            .or_else(|| response.get("data"))
            .and_then(|r| r.as_array())
        {
            arr.iter().collect()
        } else if let Some(arr) = response.as_array() {
            arr.iter().collect()
        } else if response.is_object() && response.get("val").is_some() {
            // Single row result
            vec![response]
        } else {
            return Ok(Vec::new());
        };

        let mut results = Vec::new();
        for row in rows.iter().take(3) {
            if let Some(obj) = row.as_object() {
                let val = obj
                    .get("val")
                    .or_else(|| obj.get("VAL"))
                    .and_then(|v| {
                        if v.is_string() {
                            v.as_str().map(|s| s.to_string())
                        } else if v.is_number() {
                            Some(v.to_string())
                        } else if v.is_boolean() {
                            Some(if v.as_bool().unwrap_or(false) { "true" } else { "false" }.to_string())
                        } else {
                            None
                        }
                    });

                let pct = obj
                    .get("pct")
                    .or_else(|| obj.get("PCT"))
                    .and_then(|v| v.as_f64());

                if let (Some(val_str), Some(pct_val)) = (val, pct) {
                    // Truncate long values for readability
                    let display_val = if val_str.len() > 30 {
                        format!("{}...", &val_str[..27])
                    } else {
                        val_str
                    };
                    results.push(format!("{} ({:.1}%)", display_val, pct_val));
                }
            }
        }

        Ok(results)
    }

    // ========== Response Parsing Helpers ==========

    fn parse_list_response(&self, response: Value) -> Result<Vec<String>, String> {
        // Try to extract array from various response formats
        if let Some(arr) = response.as_array() {
            return Ok(arr.iter().filter_map(|v| v.as_str().map(String::from)).collect());
        }
        if let Some(result) = response.get("result") {
            if let Some(arr) = result.as_array() {
                return Ok(arr.iter().filter_map(|v| v.as_str().map(String::from)).collect());
            }
        }
        if let Some(data) = response.get("data") {
            if let Some(arr) = data.as_array() {
                return Ok(arr.iter().filter_map(|v| v.as_str().map(String::from)).collect());
            }
        }
        Err(format!("Unexpected response format: {}", response))
    }

    fn parse_sql_column_response(&self, response: Value, column_name: &str) -> Result<Vec<String>, String> {
        // Parse SQL result set and extract a single column
        // Handle multiple response formats:
        // 1. {"rows": [...]} or {"result": [...]} or {"data": [...]}
        // 2. Direct array: [{"name": "value"}, ...]
        // 3. Single object: {"name": "value"} (single row result)
        
        let rows: Vec<&Value> = if let Some(arr) = response
            .get("rows")
            .or_else(|| response.get("result"))
            .or_else(|| response.get("data"))
            .and_then(|r| r.as_array())
        {
            // Case 1: Wrapped in rows/result/data key
            arr.iter().collect()
        } else if let Some(arr) = response.as_array() {
            // Case 2: Direct array
            arr.iter().collect()
        } else if response.is_object() && response.get(column_name).is_some() {
            // Case 3: Single object (single row result from MCP toolbox)
            vec![&response]
        } else {
            return Err(format!("No rows in response: {}", response));
        };

        Ok(rows
            .iter()
            .filter_map(|row| {
                if let Some(obj) = row.as_object() {
                    obj.get(column_name)
                        .or_else(|| obj.get(&column_name.to_uppercase()))
                        .and_then(|v| v.as_str())
                        .map(String::from)
                } else if let Some(arr) = row.as_array() {
                    arr.first().and_then(|v| v.as_str()).map(String::from)
                } else {
                    None
                }
            })
            .collect())
    }

    fn parse_bigquery_table_info(
        &self,
        source_id: &str,
        kind: SupportedDatabaseKind,
        sql_dialect: &str,
        response: &Value,
    ) -> Result<CachedTableSchema, String> {
        // Toolbox returns Schema as a top-level array with Pascal-case field names
        let fields = response
            .get("Schema")
            .and_then(|s| s.as_array())
            .ok_or("No Schema array in response")?;

        let columns: Vec<CachedColumnSchema> = fields
            .iter()
            .filter_map(|f| {
                // Pascal-case field names: Name, Type, Required, Description
                let name = f.get("Name")?.as_str()?.to_string();
                let data_type = f.get("Type")?.as_str()?.to_string();
                let required = f.get("Required").and_then(|r| r.as_bool()).unwrap_or(false);
                Some(CachedColumnSchema {
                    name,
                    data_type,
                    nullable: !required,
                    description: f.get("Description")
                        .and_then(|d| d.as_str())
                        .filter(|s| !s.is_empty())
                        .map(String::from),
                    special_attributes: Vec::new(),
                    top_values: Vec::new(),
                })
            })
            .collect();

        // FullID format: "project:dataset.table"
        let full_id = response
            .get("FullID")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        
        // Parse fully_qualified_name from FullID
        let fully_qualified_name = if full_id.contains(':') {
            // Convert "project:dataset.table" to "project.dataset.table"
            full_id.replace(':', ".")
        } else {
            full_id.to_string()
        };

        // Extract clustering info (Pascal-case)
        let cluster_columns = response
            .get("Clustering")
            .and_then(|c| c.as_object())
            .and_then(|c| c.get("Fields"))
            .and_then(|f| f.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_str().map(String::from)).collect())
            .unwrap_or_default();

        // Extract partitioning info (Pascal-case)
        let partition_columns = response
            .get("TimePartitioning")
            .and_then(|tp| tp.as_object())
            .and_then(|tp| tp.get("Field"))
            .and_then(|f| f.as_str())
            .map(|f| vec![f.to_string()])
            .unwrap_or_default();

        Ok(CachedTableSchema {
            fully_qualified_name,
            source_id: source_id.to_string(),
            kind,
            sql_dialect: sql_dialect.to_string(),
            enabled: true,
            columns,
            primary_keys: Vec::new(), // BigQuery doesn't have traditional PKs
            partition_columns,
            cluster_columns,
            description: response.get("Description")
                .and_then(|d| d.as_str())
                .filter(|s| !s.is_empty())
                .map(String::from),
        })
    }

    fn parse_table_name(
        &self,
        kind: SupportedDatabaseKind,
        fully_qualified: &str,
    ) -> Result<(String, String), String> {
        let parts: Vec<&str> = fully_qualified.split('.').collect();
        match kind {
            SupportedDatabaseKind::Postgres | SupportedDatabaseKind::Mysql => {
                if parts.len() >= 2 {
                    Ok((parts[parts.len() - 2].to_string(), parts[parts.len() - 1].to_string()))
                } else {
                    Ok(("public".to_string(), parts[0].to_string()))
                }
            }
            SupportedDatabaseKind::Sqlite => {
                Ok(("main".to_string(), parts.last().unwrap_or(&"").to_string()))
            }
            _ => Err(format!("Unsupported kind for parse_table_name: {:?}", kind)),
        }
    }

    fn parse_column_info(
        &self,
        kind: SupportedDatabaseKind,
        response: &Value,
    ) -> Result<Vec<CachedColumnSchema>, String> {
        // Handle multiple response formats:
        // 1. {"rows": [...]} or {"result": [...]}
        // 2. Direct array: [...]
        // 3. Single object for single-row results
        let rows: Vec<&Value> = if let Some(arr) = response
            .get("rows")
            .or_else(|| response.get("result"))
            .and_then(|r| r.as_array())
        {
            arr.iter().collect()
        } else if let Some(arr) = response.as_array() {
            arr.iter().collect()
        } else if response.is_object() {
            // Single row result
            vec![response]
        } else {
            return Err(format!("No rows in column info response: {}", response));
        };

        Ok(rows
            .iter()
            .filter_map(|row| {
                if kind == SupportedDatabaseKind::Sqlite {
                    // SQLite PRAGMA table_info returns objects with these fields:
                    // {"cid": 0, "name": "col_name", "type": "INTEGER", "notnull": 0, "dflt_value": null, "pk": 0}
                    if let Some(obj) = row.as_object() {
                        // MCP toolbox returns object format from PRAGMA
                        return Some(CachedColumnSchema {
                            name: obj.get("name")?.as_str()?.to_string(),
                            data_type: obj.get("type")?.as_str()?.to_string(),
                            nullable: obj.get("notnull")?.as_i64()? == 0,
                            description: None,
                            special_attributes: Vec::new(),
                            top_values: Vec::new(),
                        });
                    }
                    // Legacy array format
                    let arr = row.as_array()?;
                    Some(CachedColumnSchema {
                        name: arr.get(1)?.as_str()?.to_string(),
                        data_type: arr.get(2)?.as_str()?.to_string(),
                        nullable: arr.get(3)?.as_i64()? == 0,
                        description: None,
                        special_attributes: Vec::new(),
                        top_values: Vec::new(),
                    })
                } else {
                    // Standard INFORMATION_SCHEMA format
                    let obj = row.as_object()?;
                    Some(CachedColumnSchema {
                        name: obj.get("column_name")?.as_str()?.to_string(),
                        data_type: obj.get("data_type")?.as_str()?.to_string(),
                        nullable: obj.get("is_nullable")?.as_str()? == "YES",
                        description: None,
                        special_attributes: Vec::new(),
                        top_values: Vec::new(),
                    })
                }
            })
            .collect())
    }

    fn parse_sql_execution_result(&self, response: &Value) -> Result<SqlExecutionResult, String> {
        let mut columns: Vec<String> = Vec::new();
        let mut rows: Vec<Vec<Value>> = Vec::new();

        if let Some(arr) = response.as_array() {
            // Case 1: Raw array of objects (records) - common for BigQuery
            if !arr.is_empty() {
                // Collect all unique keys from all objects to ensure we don't miss any columns
                let mut all_keys = std::collections::BTreeSet::new();
                for row_val in arr {
                    if let Some(obj) = row_val.as_object() {
                        for key in obj.keys() {
                            all_keys.insert(key.clone());
                        }
                    }
                }
                columns = all_keys.into_iter().collect();

                for row_val in arr {
                    if let Some(obj) = row_val.as_object() {
                        let mut row = Vec::new();
                        for key in &columns {
                            row.push(obj.get(key).cloned().unwrap_or(Value::Null));
                        }
                        rows.push(row);
                    }
                }
            }
        } else if let Some(obj) = response.as_object() {
            // Case 2: Structured object with explicit "columns" and "rows"/"data"
            let rows_data = obj
                .get("rows")
                .or_else(|| obj.get("data"))
                .and_then(|r| r.as_array());

            if let Some(arr) = rows_data {
                columns = obj
                    .get("columns")
                    .and_then(|c| c.as_array())
                    .map(|arr| arr.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                    .unwrap_or_default();

                // If columns weren't explicit, collect from all rows
                if columns.is_empty() {
                    let mut all_keys = std::collections::BTreeSet::new();
                    for row_val in arr {
                        if let Some(row_obj) = row_val.as_object() {
                            for key in row_obj.keys() {
                                all_keys.insert(key.clone());
                            }
                        }
                    }
                    columns = all_keys.into_iter().collect();
                }

                for row_val in arr {
                    if let Some(row_obj) = row_val.as_object() {
                        let mut row = Vec::new();
                        for key in &columns {
                            row.push(row_obj.get(key).cloned().unwrap_or(Value::Null));
                        }
                        rows.push(row);
                    } else if let Some(row_arr) = row_val.as_array() {
                        rows.push(row_arr.clone());
                    }
                }
            } else {
                // Case 3: Single record object (e.g. from an aggregation query)
                columns = obj.keys().cloned().collect();
                if !columns.is_empty() {
                    let mut row = Vec::new();
                    for key in &columns {
                        row.push(obj.get(key).cloned().unwrap_or(Value::Null));
                    }
                    rows.push(row);
                }
            }
        }

        let row_count = rows.len();

        Ok(SqlExecutionResult {
            success: true,
            columns,
            rows,
            row_count,
            error: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_toolbox_status_default() {
        let status = ToolboxStatus::default();
        assert!(!status.running);
        assert!(status.connected_sources.is_empty());
        assert!(status.error.is_none());
    }

    #[test]
    fn test_sql_execution_result_serde() {
        let result = SqlExecutionResult {
            success: true,
            columns: vec!["id".to_string(), "name".to_string()],
            rows: vec![vec![json!(1), json!("test")]],
            row_count: 1,
            error: None,
        };

        let json = serde_json::to_string(&result).unwrap();
        let parsed: SqlExecutionResult = serde_json::from_str(&json).unwrap();

        assert!(parsed.success);
        assert_eq!(parsed.columns.len(), 2);
        assert_eq!(parsed.row_count, 1);
    }

    #[test]
    fn test_parse_sql_execution_result_array() {
        let actor = DatabaseToolboxActor::new(
            tokio::sync::mpsc::channel(1).1,
            Arc::new(RwLock::new(DatabaseToolboxState::default())),
            tokio::sync::mpsc::channel(1).0,
        );

        let array_response = json!([
            {"id": 1, "name": "Alice"},
            {"id": 2, "name": "Bob"}
        ]);

        let result = actor.parse_sql_execution_result(&array_response).unwrap();
        assert_eq!(result.columns.len(), 2);
        assert!(result.columns.contains(&"id".to_string()));
        assert!(result.columns.contains(&"name".to_string()));
        assert_eq!(result.rows.len(), 2);
        assert_eq!(result.row_count, 2);
    }

    /// Runs the actor against an MCP host that refuses every program it is asked to start, as Smart
    /// App Control does. Returns the ids it was asked to start.
    async fn start_with_blocked_programs(
        sources: Vec<DatabaseSourceConfig>,
    ) -> (DatabaseToolboxActor, Result<(), String>, Vec<String>) {
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let host = tokio::spawn(async move {
            let mut asked = Vec::new();
            while let Some(msg) = rx.recv().await {
                if let McpHostMsg::SyncEnabledServers { configs, respond_to } = msg {
                    let started: Vec<_> = configs.into_iter().filter(|c| c.enabled).map(|c| c.id).collect();
                    asked.extend(started.clone());
                    let _ = respond_to.send(started.into_iter().map(|id| (id, Err("os error 4551".into()))).collect());
                }
            }
            asked
        });
        let mut actor = DatabaseToolboxActor::new(
            tokio::sync::mpsc::channel(1).1,
            Arc::new(RwLock::new(DatabaseToolboxState::default())),
            tx,
        );
        let result = actor.start_toolbox(DatabaseToolboxConfig { enabled: true, sources }).await;
        let (unused, _) = tokio::sync::mpsc::channel(1);
        actor.mcp_host_tx = unused;
        (actor, result, host.await.unwrap())
    }

    fn source(id: &str, kind: SupportedDatabaseKind) -> DatabaseSourceConfig {
        let mut s = DatabaseSourceConfig::new(id.into(), id.into(), kind);
        s.enabled = true;
        s
    }

    // rc3: Smart App Control blocked the toolbox (Bob), and one unusable source stopped every other one (Pat).
    #[tokio::test]
    async fn a_sqlite_file_answers_while_every_outside_program_is_blocked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("books.db");
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE books (title TEXT, price INTEGER); INSERT INTO books VALUES ('a', 12), ('b', 5);")
            .unwrap();
        let mut books = source("books", SupportedDatabaseKind::Sqlite);
        books.env.insert("SQLITE_DATABASE".into(), path.to_string_lossy().into_owned());
        let unfinished = source("New sqlite Source", SupportedDatabaseKind::Sqlite);
        let mut warehouse = source("warehouse", SupportedDatabaseKind::Postgres);
        warehouse.command = Some("some-toolbox".into());

        let (actor, result, asked) = start_with_blocked_programs(vec![unfinished, books, warehouse]).await;
        assert_eq!(result, Ok(()));
        assert_eq!(asked, ["warehouse"], "no program is started for SQLite");
        let status = actor.state.read().await.status.clone();
        assert_eq!(status.connected_sources, ["books"]);
        assert!(status.source_errors["New sqlite Source"].contains("No database file is chosen"));
        assert!(status.source_errors["warehouse"].contains("4551"));

        assert_eq!(actor.enumerate_tables("books", "main").await.unwrap(), ["books"]);
        let columns = actor.get_table_info("books", "books").await.unwrap().columns;
        assert_eq!(columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["title", "price"]);
        let total = actor.sql_select("books", "SELECT sum(price) AS total FROM books", &[]).await.unwrap();
        assert_eq!(total.rows, [[json!(17)]]);
        assert!(actor.sql_select("books", "DELETE FROM books", &[]).await.is_err());
    }

    #[tokio::test]
    async fn nothing_connecting_is_an_error_that_names_each_source() {
        let mut warehouse = source("warehouse", SupportedDatabaseKind::Postgres);
        warehouse.command = Some("some-toolbox".into());
        let (_, result, _) = start_with_blocked_programs(vec![warehouse]).await;
        let error = result.unwrap_err();
        assert!(error.contains("warehouse") && error.contains("4551"), "{error}");
    }

    #[tokio::test]
    async fn turning_databases_off_stops_reading_sqlite_files() {
        let (mut actor, _, _) = start_with_blocked_programs(vec![source("s", SupportedDatabaseKind::Sqlite)]).await;
        actor.mcp_host_tx = tokio::sync::mpsc::channel(1).0;
        let _ = actor.stop_toolbox().await;
        assert!(actor.sql_select("s", "SELECT 1", &[]).await.unwrap_err().contains("not configured"));
    }
}
