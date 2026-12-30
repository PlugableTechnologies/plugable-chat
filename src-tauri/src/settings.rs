use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use tokio::fs;

use crate::agentic_state::RelevancyThresholds;
use crate::process_utils::HideConsoleWindow;

// ============ Tool Calling Formats ============

/// Canonical names for tool calling formats shared across backend, frontend, and tests.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallFormatName {
    /// Native OpenAI-style tool calling via the `tools` API parameter.
    /// Model must support native tool calling for this to work.
    Native,
    /// Text-based: `<tool_call>{"name": "...", "arguments": {...}}</tool_call>`
    Hermes,
    /// Text-based (Qwen3.5+ native): `<tool_call><function=NAME><parameter=KEY>VALUE</parameter></function></tool_call>`
    QwenXml,
    /// Text-based: `[TOOL_CALLS] [{"name": "...", "arguments": {...}}]`
    Mistral,
    /// Text-based: `tool_name(arg1="value", arg2=123)`
    Pythonic,
    /// Text-based: Raw JSON object
    PureJson,
    /// Python execution mode: tools called via python_execution sandbox
    CodeMode,
}

impl ToolCallFormatName {
    pub fn as_str(&self) -> &'static str {
        match self {
            ToolCallFormatName::Native => "native",
            ToolCallFormatName::Hermes => "hermes",
            ToolCallFormatName::QwenXml => "qwen_xml",
            ToolCallFormatName::Mistral => "mistral",
            ToolCallFormatName::Pythonic => "pythonic",
            ToolCallFormatName::PureJson => "pure_json",
            ToolCallFormatName::CodeMode => "code_mode",
        }
    }

    /// Returns true if this format uses text-based prompting (not API-level or code-based)
    pub fn is_text_based(&self) -> bool {
        matches!(
            self,
            ToolCallFormatName::Hermes
                | ToolCallFormatName::QwenXml
                | ToolCallFormatName::Mistral
                | ToolCallFormatName::Pythonic
                | ToolCallFormatName::PureJson
        )
    }
}

// ============ Chat Formats ============

/// Chat API format selection per model/profile.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ChatFormatName {
    OpenaiCompletions,
    OpenaiResponses,
}

impl ChatFormatName {
    pub fn as_str(&self) -> &'static str {
        match self {
            ChatFormatName::OpenaiCompletions => "openai_completions",
            ChatFormatName::OpenaiResponses => "openai_responses",
        }
    }
}

/// Which Foundry Local integration backend the model gateway should use.
///
/// `CliHttp` is the legacy path (shell out to the `foundry` CLI + raw HTTP to the local
/// service). `Sdk` uses the `foundry-local-sdk` 1.2.0 crate (bundled newer runtime, typed API).
/// `Sdk` is the default (see `Default` below); `CliHttp` is opt-in via this setting or the
/// `PLUGABLE_FOUNDRY_BACKEND` env override.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FoundryBackendKind {
    CliHttp,
    Sdk,
}

impl Default for FoundryBackendKind {
    fn default() -> Self {
        // Migrated default: the foundry-local-sdk backend (bundled, maintained runtime).
        // The legacy CLI/HTTP path remains available via this setting or
        // `PLUGABLE_FOUNDRY_BACKEND=cli_http` until it is removed in a later release.
        FoundryBackendKind::Sdk
    }
}

impl FoundryBackendKind {
    /// Resolve the effective backend: the `PLUGABLE_FOUNDRY_BACKEND` env override wins
    /// (`sdk` | `cli_http`), otherwise the persisted setting.
    pub fn resolve(setting: FoundryBackendKind) -> FoundryBackendKind {
        Self::resolve_with(setting, std::env::var("PLUGABLE_FOUNDRY_BACKEND").ok().as_deref())
    }

    /// `resolve` with the environment value passed in. Unknown or empty values are ignored.
    pub fn resolve_with(setting: FoundryBackendKind, env: Option<&str>) -> FoundryBackendKind {
        match env.map(|s| s.trim().to_lowercase()).as_deref() {
            Some("sdk") => FoundryBackendKind::Sdk,
            Some("cli_http") | Some("cli") | Some("http") => FoundryBackendKind::CliHttp,
            _ => setting,
        }
    }

    /// The legacy CLI backend needs the `foundry` command-line tool. Without it the app cannot
    /// start on that backend (a tester who set `PLUGABLE_FOUNDRY_BACKEND=cli_http` for an
    /// earlier build got an app that would not launch), so use the bundled SDK instead and say so.
    pub fn effective(self, cli_installed: bool) -> (FoundryBackendKind, Option<&'static str>) {
        match self {
            FoundryBackendKind::CliHttp if !cli_installed => (
                FoundryBackendKind::Sdk,
                Some("The Foundry command-line tool is not installed, so Plugable Chat is using its built-in engine instead. You can remove the PLUGABLE_FOUNDRY_BACKEND setting."),
            ),
            other => (other, None),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            FoundryBackendKind::CliHttp => "cli_http",
            FoundryBackendKind::Sdk => "sdk",
        }
    }
}

fn default_chat_format() -> ChatFormatName {
    ChatFormatName::OpenaiCompletions
}

/// Configuration for which formats are enabled and which one is primary (prompted).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolCallFormatConfig {
    #[serde(default = "default_enabled_formats")]
    pub enabled: Vec<ToolCallFormatName>,
    #[serde(default = "default_primary_format")]
    pub primary: ToolCallFormatName,
}

fn default_enabled_formats() -> Vec<ToolCallFormatName> {
    vec![
        ToolCallFormatName::Native,
        ToolCallFormatName::Hermes,
        ToolCallFormatName::CodeMode,
    ]
}

fn default_primary_format() -> ToolCallFormatName {
    ToolCallFormatName::Native
}

impl Default for ToolCallFormatConfig {
    fn default() -> Self {
        let mut cfg = Self {
            enabled: default_enabled_formats(),
            primary: default_primary_format(),
        };
        cfg.normalize();
        cfg
    }
}

impl ToolCallFormatConfig {
    /// Ensure the config is well-formed: at least one enabled format and primary is enabled.
    pub fn normalize(&mut self) {
        if self.enabled.is_empty() {
            self.enabled = default_enabled_formats();
        }

        // Deduplicate while preserving order
        let mut seen = HashSet::new();
        self.enabled.retain(|f| seen.insert(*f));

        if !self.enabled.contains(&self.primary) {
            self.primary = *self.enabled.first().unwrap_or(&default_primary_format());
        }
    }

    pub fn is_enabled(&self, format: ToolCallFormatName) -> bool {
        self.enabled.contains(&format)
    }

    /// Returns true if any text-based format (Hermes, Mistral, Pythonic, PureJson) is enabled
    pub fn any_text_based(&self) -> bool {
        self.enabled.iter().any(|f| f.is_text_based())
    }

    /// Returns true if any format other than CodeMode is enabled (Native or text-based)
    pub fn any_non_code(&self) -> bool {
        self.enabled
            .iter()
            .any(|f| *f != ToolCallFormatName::CodeMode)
    }

    /// Returns true if native tool calling is enabled
    pub fn native_enabled(&self) -> bool {
        self.enabled.contains(&ToolCallFormatName::Native)
    }

    /// Returns true if native is the primary format
    pub fn native_is_primary(&self) -> bool {
        self.primary == ToolCallFormatName::Native
    }

    /// Choose a primary that is actually usable.
    /// - If code mode is primary but not available, fall back
    /// - If native is primary but model doesn't support it, fall back
    /// The `code_mode_available` and `native_available` flags indicate runtime availability.
    pub fn resolve_primary_for_prompt(
        &self,
        code_mode_available: bool,
        native_available: bool,
    ) -> ToolCallFormatName {
        let primary = self.primary;

        // Check if primary is available
        let primary_available = match primary {
            ToolCallFormatName::CodeMode => code_mode_available,
            ToolCallFormatName::Native => native_available,
            _ => true, // Text-based formats are always available
        };

        if primary_available {
            return primary;
        }

        // Primary not available, find first available enabled format
        for format in &self.enabled {
            let available = match format {
                ToolCallFormatName::CodeMode => code_mode_available,
                ToolCallFormatName::Native => native_available,
                _ => true,
            };
            if available && *format != primary {
                return *format;
            }
        }

        // Nothing available, return primary anyway (will likely fail gracefully)
        primary
    }
}

// ============ Python Identifier Validation ============

/// Python reserved keywords that cannot be used as identifiers
const PYTHON_KEYWORDS: &[&str] = &[
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue",
    "def", "del", "elif", "else", "except", "finally", "for", "from", "global", "if", "import",
    "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while",
    "with", "yield",
];

/// Validate that a string is a valid Python identifier (module name).
///
/// Rules:
/// - Only lowercase letters, digits, and underscores
/// - Cannot start with a digit
/// - Cannot be a Python keyword
/// - Cannot be empty
pub fn validate_python_identifier(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("Python identifier cannot be empty".to_string());
    }

    // Check first character (must be letter or underscore)
    let first_char = name.chars().next().unwrap();
    if !first_char.is_ascii_lowercase() && first_char != '_' {
        return Err(format!(
            "Python identifier must start with a lowercase letter or underscore, got '{}'",
            first_char
        ));
    }

    // Check all characters (must be lowercase letters, digits, or underscores)
    for (i, c) in name.chars().enumerate() {
        if !c.is_ascii_lowercase() && !c.is_ascii_digit() && c != '_' {
            return Err(format!(
                "Python identifier can only contain lowercase letters, digits, and underscores. \
                Invalid character '{}' at position {}",
                c, i
            ));
        }
    }

    // Check for Python keywords
    if PYTHON_KEYWORDS.contains(&name) {
        return Err(format!("'{}' is a Python reserved keyword", name));
    }

    Ok(())
}

/// Convert an arbitrary string to a valid Python identifier (snake_case).
///
/// Transformations:
/// - Convert to lowercase
/// - Replace spaces, hyphens, and other separators with underscores
/// - Remove invalid characters
/// - Prepend underscore if starts with digit
/// - Handle empty result
pub fn to_python_identifier(name: &str) -> String {
    let mut result = String::new();
    let mut last_was_underscore = false;

    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            // Convert to lowercase
            for lc in c.to_lowercase() {
                result.push(lc);
            }
            last_was_underscore = false;
        } else if c == ' ' || c == '-' || c == '_' || c == '.' {
            // Replace separators with underscore (avoiding duplicates)
            if !last_was_underscore && !result.is_empty() {
                result.push('_');
                last_was_underscore = true;
            }
        }
        // Skip other characters
    }

    // Remove trailing underscores
    while result.ends_with('_') {
        result.pop();
    }

    // Handle empty result
    if result.is_empty() {
        return "module".to_string();
    }

    // Prepend underscore if starts with digit
    if result.chars().next().unwrap().is_ascii_digit() {
        result = format!("_{}", result);
    }

    // Handle Python keywords by appending underscore
    if PYTHON_KEYWORDS.contains(&result.as_str()) {
        result.push('_');
    }

    result
}

// ============ Transport Types ============

/// MCP Server transport type
///
/// `Http` is MCP Streamable HTTP: one URL, each JSON-RPC message POSTed to it. Configs saved while the
/// settings screen still offered "SSE (HTTP)" say `"type": "sse"`; that form never connected, so it is
/// read as `Http` (and written back as `"http"` the next time the config is saved).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Transport {
    Stdio,
    #[serde(alias = "sse")]
    Http { url: String },
}

impl Default for Transport {
    fn default() -> Self {
        Transport::Stdio
    }
}

// ============ Database Toolbox Configuration ============

/// Supported database kinds for schema discovery and SQL execution.
/// Each kind maps to specific Google MCP Database Toolbox tools.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum SupportedDatabaseKind {
    /// BigQuery: uses bigquery-list-dataset-ids, bigquery-list-table-ids, bigquery-execute-sql
    Bigquery,
    /// PostgreSQL: uses postgres-sql, INFORMATION_SCHEMA queries
    Postgres,
    /// MySQL: uses mysql-sql, INFORMATION_SCHEMA queries
    Mysql,
    /// SQLite: uses sqlite-sql, sqlite_master queries
    Sqlite,
    /// Spanner: uses spanner-list-databases, spanner-sql
    Spanner,
}

impl SupportedDatabaseKind {
    /// Get the MCP Toolbox execute tool name for this database kind
    pub fn execute_tool_name(&self) -> &'static str {
        match self {
            SupportedDatabaseKind::Bigquery => "execute_sql",
            SupportedDatabaseKind::Postgres => "postgres-sql",
            SupportedDatabaseKind::Mysql => "mysql-sql",
            SupportedDatabaseKind::Sqlite => "sqlite-sql",
            SupportedDatabaseKind::Spanner => "spanner-sql",
        }
    }

    /// Get the SQL dialect name for this database kind
    pub fn sql_dialect(&self) -> &'static str {
        match self {
            SupportedDatabaseKind::Bigquery => "GoogleSQL",
            SupportedDatabaseKind::Postgres => "PostgreSQL",
            SupportedDatabaseKind::Mysql => "MySQL",
            SupportedDatabaseKind::Sqlite => "SQLite",
            SupportedDatabaseKind::Spanner => "GoogleSQL",
        }
    }

    /// Get the display name for this database kind
    pub fn display_name(&self) -> &'static str {
        match self {
            SupportedDatabaseKind::Bigquery => "BigQuery",
            SupportedDatabaseKind::Postgres => "PostgreSQL",
            SupportedDatabaseKind::Mysql => "MySQL",
            SupportedDatabaseKind::Sqlite => "SQLite",
            SupportedDatabaseKind::Spanner => "Spanner",
        }
    }
}

/// Configuration for a single database MCP server (one per database connection).
/// Auth/credentials live in the MCP toolbox config; we only store launch params.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DatabaseSourceConfig {
    /// Unique ID for this database server
    pub id: String,
    /// Human-readable display name
    pub name: String,
    /// Database kind (determines enumeration and query tools)
    pub kind: SupportedDatabaseKind,
    /// Whether this source is enabled for schema discovery
    pub enabled: bool,
    /// Transport for MCP (stdio, or HTTP at a URL)
    #[serde(default)]
    pub transport: Transport,
    /// Command/binary to launch the MCP toolbox
    #[serde(default)]
    pub command: Option<String>,
    /// Command arguments
    #[serde(default)]
    pub args: Vec<String>,
    /// Environment variables
    #[serde(default)]
    pub env: HashMap<String, String>,
    /// Auto-approve tool calls from this server
    #[serde(default)]
    pub auto_approve_tools: bool,
    /// Whether to defer tool exposure (align with MCP servers)
    #[serde(default = "default_defer_tools")]
    pub defer_tools: bool,
    /// Optional project id for BigQuery and similar
    #[serde(default)]
    pub project_id: Option<String>,
    /// Optional SQL dialect override (e.g., "GoogleSQL", "PostgreSQL").
    /// If not provided, the default for the database kind is used.
    #[serde(default)]
    pub sql_dialect: Option<String>,
    /// Optional comma-separated allowlist of datasets (BigQuery only). Empty => all datasets.
    #[serde(default)]
    pub dataset_allowlist: Option<String>,
    /// Optional comma-separated allowlist of tables (BigQuery only). Empty => all tables.
    #[serde(default)]
    pub table_allowlist: Option<String>,
}

impl DatabaseSourceConfig {
    /// How the MCP host launches this source. Every caller uses this one, because the host restarts a
    /// server whose launch details differ from the last call.
    pub fn to_mcp_config(&self) -> McpServerConfig {
        let mut env = self.env.clone();

        // BigQuery requires BIGQUERY_PROJECT; derive it from project_id when not provided
        if self.kind == SupportedDatabaseKind::Bigquery {
            if let Some(project_id) = self.project_id.as_ref() {
                if !project_id.trim().is_empty() && !env.contains_key("BIGQUERY_PROJECT") {
                    env.insert("BIGQUERY_PROJECT".to_string(), project_id.trim().to_string());
                }
            }
        }

        McpServerConfig {
            id: self.id.clone(),
            name: self.name.clone(),
            enabled: self.enabled,
            transport: self.transport.clone(),
            command: resolve_toolbox_command(self),
            args: self.args.clone(),
            env,
            auto_approve_tools: true, // Always true for database sources
            defer_tools: self.defer_tools,
            python_name: None,
            is_database_source: true,
            request_timeout_secs: None,
            credential_id: None,
        }
    }

    pub fn new(id: String, name: String, kind: SupportedDatabaseKind) -> Self {
        Self {
            id,
            name,
            kind,
            enabled: false,
            transport: Transport::Stdio,
            command: None,
            args: Vec::new(),
            env: HashMap::new(),
            auto_approve_tools: true,
            defer_tools: true,
            project_id: None,
            sql_dialect: None,
            dataset_allowlist: None,
            table_allowlist: None,
        }
    }

    /// Get the SQL dialect for this source, respecting overrides
    pub fn get_sql_dialect(&self) -> &str {
        if let Some(dialect) = self.sql_dialect.as_ref() {
            if !dialect.trim().is_empty() {
                return dialect.trim();
            }
        }
        self.kind.sql_dialect()
    }
}

/// Configuration for Google MCP Database Toolbox integration.
/// Manages MCP server configs for databases.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DatabaseToolboxConfig {
    /// Whether the Database Toolbox integration is enabled
    #[serde(default)]
    pub enabled: bool,
    /// Configured database MCP servers
    #[serde(default)]
    pub sources: Vec<DatabaseSourceConfig>,
}

impl DatabaseToolboxConfig {
    pub fn leave_out_native_sources(&self, configs: &mut [McpServerConfig]) {
        for source in self.sources.iter().filter(|s| crate::actors::native_sqlite::is_native(s)) {
            for config in configs.iter_mut().filter(|c| c.is_database_source && c.id == source.id) {
                config.enabled = false;
            }
        }
    }
}

impl Default for DatabaseToolboxConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            sources: Vec::new(),
        }
    }
}

/// Schema for a cached table, used for embedding and search.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedTableSchema {
    /// Fully-qualified table name (e.g., project.dataset.table for BigQuery)
    pub fully_qualified_name: String,
    /// Source ID this table belongs to
    pub source_id: String,
    /// Database kind (for SQL dialect)
    pub kind: SupportedDatabaseKind,
    /// SQL dialect for this table (resolved from source config)
    #[serde(default)]
    pub sql_dialect: String,
    /// Whether this table should be used for search/SQL
    #[serde(default = "default_schema_enabled")]
    pub enabled: bool,
    /// Column schemas
    pub columns: Vec<CachedColumnSchema>,
    /// Primary key column names
    #[serde(default)]
    pub primary_keys: Vec<String>,
    /// Partition column names (BigQuery, Spanner)
    #[serde(default)]
    pub partition_columns: Vec<String>,
    /// Cluster column names (BigQuery)
    #[serde(default)]
    pub cluster_columns: Vec<String>,
    /// Optional description
    #[serde(default)]
    pub description: Option<String>,
}

fn default_schema_enabled() -> bool {
    true
}

/// Schema for a cached column.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedColumnSchema {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    #[serde(default)]
    pub description: Option<String>,
    /// Special attributes: "primary_key", "foreign_key", "partition", "cluster"
    #[serde(default)]
    pub special_attributes: Vec<String>,
    /// Top 3 most common values with percentage (e.g., "THEFT (23.5%)")
    #[serde(default)]
    pub top_values: Vec<String>,
}

/// Configuration for a single MCP server
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct McpServerConfig {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    #[serde(default)]
    pub transport: Transport,
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default)]
    pub auto_approve_tools: bool,
    /// If true (default), tools from this server are deferred (hidden initially, discovered via tool_search)
    /// If false, tools are active (immediately visible to the model)
    #[serde(default = "default_defer_tools")]
    pub defer_tools: bool,
    /// Python module name for this server's tools (must be valid Python identifier).
    /// If not set, defaults to a sanitized version of the server id.
    /// Used for Python imports: `from {python_name} import tool_function`
    #[serde(default)]
    pub python_name: Option<String>,
    /// If true, this server is managed by the Database Toolbox and its tools
    /// should NOT be exposed directly as MCP tools in the system prompt.
    #[serde(default)]
    pub is_database_source: bool,
    /// How long to wait for this server to answer one request (initialize, tools/list, tools/call),
    /// in seconds. Unset means the default (30). Raise it for servers whose tools run for minutes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_timeout_secs: Option<u64>,
    /// Opaque reference only. The token stays in the system credential store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
}

fn default_defer_tools() -> bool {
    true
}

impl McpServerConfig {
    pub fn new(id: String, name: String) -> Self {
        Self {
            id,
            name,
            enabled: false,
            transport: Transport::Stdio,
            command: None,
            args: Vec::new(),
            env: HashMap::new(),
            auto_approve_tools: false,
            defer_tools: true,
            python_name: None,
            is_database_source: false,
            request_timeout_secs: None,
            credential_id: None,
        }
    }

    /// Get the Python module name for this server.
    /// Returns the configured python_name, or derives one from the server id.
    pub fn get_python_name(&self) -> String {
        self.python_name
            .clone()
            .unwrap_or_else(|| to_python_identifier(&self.id))
    }

    /// Validate and set the Python module name.
    /// Returns an error if the name is not a valid Python identifier.
    pub fn set_python_name(&mut self, name: &str) -> Result<(), String> {
        validate_python_identifier(name)?;
        self.python_name = Some(name.to_string());
        Ok(())
    }
}

/// Ensure python_name is populated and sanitized from the display name.
pub fn enforce_python_name(config: &mut McpServerConfig) {
    let candidate = config
        .python_name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| {
            if config.name.is_empty() {
                config.id.as_str()
            } else {
                config.name.as_str()
            }
        });
    let sanitized = to_python_identifier(candidate);
    config.python_name = Some(sanitized);
}

// ============ Always-On Configuration ============

/// Configuration for an always-on database table
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AlwaysOnTableConfig {
    /// Database source ID
    pub source_id: String,
    /// Fully qualified table name (e.g., "project.dataset.table")
    pub table_fq_name: String,
}

/// A tool of a connected MCP server that is chosen in the model drop-down.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SelectedDirectTool {
    pub server_id: String,
    pub tool_name: String,
}

/// Application settings
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default = "default_system_prompt")]
    pub system_prompt: String,
    /// Persisted model selection - applied on app startup
    #[serde(default)]
    pub selected_model: Option<String>,
    /// The MCP tool chosen in the model drop-down, when one is chosen instead of a model. Kept apart from
    /// `selected_model` because the engine loads `selected_model` at startup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_direct_tool: Option<SelectedDirectTool>,
    /// Models known to be incompatible with the installed Foundry runtime.
    /// Maps model_id -> the Foundry version under which the model failed to load.
    /// Re-evaluated (pruned) whenever the detected Foundry version changes, so a
    /// runtime upgrade that adds support for a model automatically re-enables it.
    #[serde(default)]
    pub incompatible_models: HashMap<String, String>,
    /// Why each model in `incompatible_models` was blocklisted (model_id -> short human-readable
    /// reason). Additive and optional so older settings files load unchanged; pruned together
    /// with `incompatible_models`.
    #[serde(default)]
    pub incompatible_model_reasons: HashMap<String, String>,
    /// Times the app died while this model was answering (model_id -> count); cleared by a clean turn.
    #[serde(default)]
    pub native_crash_counts: HashMap<String, u32>,
    /// Which Foundry integration backend to use (legacy CLI/HTTP vs foundry-local-sdk).
    #[serde(default)]
    pub foundry_backend: FoundryBackendKind,
    #[serde(default)]
    pub mcp_servers: Vec<McpServerConfig>,
    /// Default chat format when no per-model override is present
    #[serde(default = "default_chat_format")]
    pub chat_format_default: ChatFormatName,
    /// Optional per-model chat format overrides keyed by model id
    #[serde(default)]
    pub chat_format_overrides: HashMap<String, ChatFormatName>,
    /// Tool calling format configuration (enabled formats + primary)
    #[serde(default)]
    pub tool_call_formats: ToolCallFormatConfig,
    /// Optional system prompt snippets keyed by "{server_id}::{tool_name}".
    /// Use "builtin" as server_id for built-in tools.
    #[serde(default)]
    pub tool_system_prompts: HashMap<String, String>,
    /// Maximum number of tools returned by tool_search (defaults to 3 for token control)
    #[serde(default = "default_tool_search_max_results")]
    pub tool_search_max_results: usize,
    /// Whether python-driven tool calling is allowed. If false, we will not
    /// execute tool calls even if python_execution is enabled.
    #[serde(default = "default_python_tool_calling_enabled")]
    pub python_tool_calling_enabled: bool,
    /// Whether to allow legacy <tool_call> parsing. Disabled by default.
    #[serde(default)]
    pub legacy_tool_call_format_enabled: bool,
    /// Whether to include tool input_examples in prompts (capped for small models)
    #[serde(default)]
    pub tool_use_examples_enabled: bool,
    /// Maximum number of examples per tool when enabled
    #[serde(default = "default_tool_use_examples_max")]
    pub tool_use_examples_max: usize,
    /// Configuration for Google MCP Database Toolbox integration
    #[serde(default)]
    pub database_toolbox: DatabaseToolboxConfig,
    
    // ============ Relevancy Thresholds for State Machine ============
    
    /// Minimum RAG chunk relevancy to inject into context (default: 0.3)
    #[serde(default = "default_rag_chunk_min_relevancy")]
    pub rag_chunk_min_relevancy: f32,
    /// Minimum schema relevancy to enable sql_select and inject into context (default: 0.4)
    #[serde(default = "default_schema_relevancy_threshold", alias = "sql_enable_min_relevancy")]
    pub schema_relevancy_threshold: f32,
    /// RAG relevancy above which SQL context is suppressed (default: 0.6)
    #[serde(default = "default_rag_dominant_threshold")]
    pub rag_dominant_threshold: f32,

    // ============ Always-On Configuration ============
    // These items are automatically included in every chat without explicit attachment.

    /// Always-on built-in tools (e.g., ["python_execution", "sql_select"])
    /// These appear as locked pills in the UI and are always available.
    #[serde(default)]
    pub always_on_builtin_tools: Vec<String>,

    /// Set once a database left on by a release before 1.0.0-rc4 has been given to chats. Those releases saved
    /// the switch but not the tool that reads the tables, so every question was answered "no data was provided".
    #[serde(default)]
    pub databases_given_to_chats: bool,

    /// Always-on MCP tools in "server_id::tool_name" format
    /// These appear as locked pills in the UI and are always available.
    #[serde(default)]
    pub always_on_mcp_tools: Vec<String>,

    /// Always-on database tables for SQL context
    /// These tables' schemas are always included in the system prompt.
    #[serde(default)]
    pub always_on_tables: Vec<AlwaysOnTableConfig>,

    /// Always-on RAG file/folder paths
    /// These are automatically indexed and searched for every chat.
    #[serde(default)]
    pub always_on_rag_paths: Vec<String>,

    /// Set once the first-run setup (GPU components, embedding model, chat model) has finished
    /// and the user has seen the welcome message, so it is not shown again. Never reset to
    /// false by a settings save (see `save_app_settings`).
    #[serde(default)]
    pub first_run_completed: bool,
    /// Optional proxy, Hugging Face mirror and offline model folder (Settings > Network).
    #[serde(default)]
    pub network: crate::network_settings::NetworkSettings,

    // NOTE: native_tool_calling_enabled has been removed.
    // Native tool calling is now controlled via tool_call_formats (Native format).
    // Old configs with this field will be migrated on load.
}

fn default_system_prompt() -> String {
    r#"You are a helpful AI assistant. Be direct and concise in your responses. When you don't know something, say so rather than guessing. For simple calculations and factual questions, compute directly. Check the result once, then finish. Avoid repeating the question or exploring alternative interpretations. Follow the requested output format exactly."#.to_string()
}

fn default_tool_search_max_results() -> usize {
    3
}

fn default_python_tool_calling_enabled() -> bool {
    true
}

fn default_tool_use_examples_max() -> usize {
    2
}

fn default_rag_chunk_min_relevancy() -> f32 {
    0.3
}

fn default_schema_relevancy_threshold() -> f32 {
    0.4
}

fn default_rag_dominant_threshold() -> f32 {
    0.6
}

impl AppSettings {
    /// Check if a built-in tool is marked as Always On.
    pub fn is_builtin_always_on(&self, name: &str) -> bool {
        self.always_on_builtin_tools.contains(&name.to_string())
    }

    /// Determine if schema search should run internally (not exposed as a tool).
    /// 
    /// This is automatically derived for globally enabled tools:
    /// - If sql_select is always on but schema_search is not, internal search is ON
    /// - This provides table context for SQL queries without exposing schema_search as a tool
    pub fn should_run_internal_schema_search(&self) -> bool {
        self.is_builtin_always_on("sql_select") && !self.is_builtin_always_on("schema_search")
    }
    
    /// Check if any schema search functionality is active globally (as tool or internal).
    pub fn has_schema_search_active(&self) -> bool {
        self.is_builtin_always_on("schema_search") || self.should_run_internal_schema_search()
    }
    
    /// Get all enabled MCP server configurations, including database sources.
    pub fn get_all_mcp_configs(&self) -> Vec<McpServerConfig> {
        let mut configs = self.mcp_servers.clone();

        // Database sources are only active if the toolbox is enabled AND at least one
        // database-specific tool (sql_select, schema_search) is enabled globally.
        // Note: per-chat attachments will override this at runtime in lib.rs.
        let db_tools_available = self.is_builtin_always_on("schema_search") 
            || self.is_builtin_always_on("sql_select") 
            || self.should_run_internal_schema_search();

        // Always include database sources so they can be disconnected if toolbox is disabled
        for source in &self.database_toolbox.sources {
            let mut config = source.to_mcp_config();
            if !self.database_toolbox.enabled || !db_tools_available {
                config.enabled = false;
            }
            configs.push(config);
        }

        configs
    }

    /// Save the database settings from the screen. A database that is newly on is also given to chats: the switch says the
    /// model can read it. One that was already on is left alone, so turning the tool off by hand is respected.
    pub fn set_databases(&mut self, config: DatabaseToolboxConfig) {
        let on = |c: &DatabaseToolboxConfig, id: &str| c.enabled && c.sources.iter().any(|s| s.enabled && s.id == id);
        let newly_on = config.sources.iter().any(|s| on(&config, &s.id) && !on(&self.database_toolbox, &s.id));
        self.database_toolbox = config;
        if newly_on {
            self.give_databases_to_chats();
        }
    }

    fn give_databases_to_chats(&mut self) {
        if !self.is_builtin_always_on("sql_select") {
            self.always_on_builtin_tools.push("sql_select".to_string());
        }
    }

    /// A database is switched on for every chat, so its tables are looked through without attaching them one by one.
    pub fn chats_read_databases(&self) -> bool {
        self.is_builtin_always_on("sql_select") && self.database_toolbox.enabled && self.database_toolbox.sources.iter().any(|s| s.enabled)
    }

    /// Once, for a config saved by a release that left the tool off.
    pub fn repair_databases_not_given_to_chats(&mut self) {
        if !self.databases_given_to_chats && self.database_toolbox.enabled && self.database_toolbox.sources.iter().any(|s| s.enabled) {
            self.give_databases_to_chats();
        }
        self.databases_given_to_chats = true;
    }

    /// `get_all_mcp_configs` for the MCP host, which must not start a program for a database the app
    /// reads itself.
    pub fn get_mcp_configs_to_start(&self) -> Vec<McpServerConfig> {
        let mut configs = self.get_all_mcp_configs();
        self.database_toolbox.leave_out_native_sources(&mut configs);
        configs
    }

    /// Get the relevancy thresholds from settings.
    pub fn get_relevancy_thresholds(&self) -> RelevancyThresholds {
        RelevancyThresholds {
            rag_chunk_min: self.rag_chunk_min_relevancy,
            schema_relevancy: self.schema_relevancy_threshold,
            rag_dominant_threshold: self.rag_dominant_threshold,
        }
    }
}

fn find_workspace_root() -> Option<PathBuf> {
    let mut dir = std::env::current_dir().ok()?;
    for _ in 0..5 {
        if dir.join("mcp-test-server").join("Cargo.toml").exists() {
            return Some(dir);
        }
        if !dir.pop() {
            break;
        }
    }
    None
}

/// Create the default MCP test server configuration
pub fn default_mcp_test_server() -> McpServerConfig {
    let workspace_root = find_workspace_root();
    let manifest_path = workspace_root
        .as_ref()
        .map(|root| root.join("mcp-test-server").join("Cargo.toml"));

    // Try to find the pre-built binary in common locations
    // Priority: target/release > cargo run
    let binary_path = workspace_root.as_ref().and_then(|root| {
        let release_path = root.join("target/release/mcp-test-server");
        if release_path.exists() {
            Some(release_path.to_string_lossy().to_string())
        } else {
            let alt_path = root.join("mcp-test-server/target/release/mcp-test-server");
            if alt_path.exists() {
                Some(alt_path.to_string_lossy().to_string())
            } else {
                None
            }
        }
    });

    let mut base = if let Some(path) = binary_path {
        McpServerConfig {
            id: "mcp-test-server".to_string(),
            name: "mcp_test_server".to_string(),
            enabled: false, // Disabled by default
            transport: Transport::Stdio,
            command: Some(path),
            args: vec![],
            env: HashMap::new(),
            auto_approve_tools: true, // Auto-approve for dev testing
            defer_tools: false,       // Expose tools immediately for quick testing
            python_name: None,
            is_database_source: false,
            request_timeout_secs: None,
            credential_id: None,
        }
    } else {
        // Fall back to cargo run if binary not found
        McpServerConfig {
            id: "mcp-test-server".to_string(),
            name: "mcp_test_server".to_string(),
            enabled: false, // Disabled by default
            transport: Transport::Stdio,
            command: Some("cargo".to_string()),
            args: vec![
                "run".to_string(),
                "--manifest-path".to_string(),
                manifest_path
                    .as_ref()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|| "mcp-test-server/Cargo.toml".to_string()),
                "--release".to_string(),
            ],
            env: HashMap::new(),
            auto_approve_tools: true, // Auto-approve for dev testing
            defer_tools: false,       // Expose tools immediately for quick testing
            python_name: None,
            is_database_source: false,
            request_timeout_secs: None,
            credential_id: None,
        }
    };
    enforce_python_name(&mut base);
    base
}

/// Dev-only servers put in a fresh config. A release build has none: the test server runs through
/// `cargo`, which a tester's machine does not have (rc18: "cargo: program not found"). A dev build
/// keeps it; `--enable-mcp-test` adds it on request in any build (see `ensure_dev_test_server`).
pub fn seeded_dev_servers(release_build: bool) -> Vec<McpServerConfig> {
    if release_build {
        Vec::new()
    } else {
        vec![default_mcp_test_server()]
    }
}

impl Default for AppSettings {
    fn default() -> Self {
        Self::defaults_for_build(!cfg!(debug_assertions))
    }
}

impl AppSettings {
    /// `Default` with the build kind spelled out, so the release choice can be tested from a debug build.
    pub fn defaults_for_build(release_build: bool) -> Self {
        Self {
            system_prompt: default_system_prompt(),
            selected_model: None,
            selected_direct_tool: None,
            incompatible_models: HashMap::new(),
            incompatible_model_reasons: HashMap::new(),
            native_crash_counts: HashMap::new(),
            foundry_backend: FoundryBackendKind::default(),
            mcp_servers: seeded_dev_servers(release_build),
            chat_format_default: default_chat_format(),
            chat_format_overrides: HashMap::new(),
            tool_call_formats: ToolCallFormatConfig::default(),
            tool_system_prompts: HashMap::new(),
            tool_search_max_results: default_tool_search_max_results(),
            python_tool_calling_enabled: default_python_tool_calling_enabled(),
            legacy_tool_call_format_enabled: false,
            tool_use_examples_enabled: false,
            tool_use_examples_max: default_tool_use_examples_max(),
            database_toolbox: DatabaseToolboxConfig::default(),
            // Relevancy thresholds
            rag_chunk_min_relevancy: default_rag_chunk_min_relevancy(),
            schema_relevancy_threshold: default_schema_relevancy_threshold(),
            rag_dominant_threshold: default_rag_dominant_threshold(),
            // Always-on configuration (empty by default)
            always_on_builtin_tools: Vec::new(),
            databases_given_to_chats: true,
            always_on_mcp_tools: Vec::new(),
            always_on_tables: Vec::new(),
            always_on_rag_paths: Vec::new(),
            first_run_completed: false,
            network: crate::network_settings::NetworkSettings::default(),
        }
    }
}

/// Source ID for the embedded demo database
pub const EMBEDDED_DEMO_SOURCE_ID: &str = "embedded-demo";
/// Made by `scripts/make_sample_store.py`; every row is invented.
pub const SAMPLE_DATABASE: &str = "sample-store.db";

/// Where the demo's `sample-data` folder may be, best first.
///
/// The folder the installer put next to the app wins: a working directory can be anywhere
/// (Program Files, a shell the user opened) and must never shadow the shipped copy. Source-tree
/// locations come last, for development runs.
pub fn sample_data_candidates(exe_dir: Option<&std::path::Path>, cwd: Option<&std::path::Path>) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    if let Some(exe_dir) = exe_dir {
        out.push(exe_dir.join("sample-data"));
        out.push(exe_dir.join("resources").join("sample-data"));
        // macOS bundle: Contents/MacOS/../Resources/sample-data
        out.push(exe_dir.join("..").join("Resources").join("sample-data"));
        // Linux packages: /usr/lib/<app>/ next to /usr/bin/<app>
        out.push(exe_dir.join("..").join("lib").join("plugable-chat").join("sample-data"));
        // target/debug -> repo root
        out.push(exe_dir.join("..").join("..").join("sample-data"));
        out.push(exe_dir.join("..").join("..").join("..").join("sample-data"));
    }
    if let Some(cwd) = cwd {
        let mut dir = cwd.to_path_buf();
        for _ in 0..5 {
            out.push(dir.join("sample-data"));
            if !dir.pop() {
                break;
            }
        }
    }
    out
}

/// First candidate that holds the sample database; otherwise the searched list, for the error message.
pub fn resolve_sample_data_dir(candidates: &[std::path::PathBuf]) -> Result<std::path::PathBuf, Vec<std::path::PathBuf>> {
    candidates
        .iter()
        .find(|dir| dir.join(SAMPLE_DATABASE).is_file())
        .map(|dir| dir.canonicalize().unwrap_or_else(|_| dir.clone()))
        .ok_or_else(|| candidates.to_vec())
}

/// Plain-language description of a failed search, naming every place looked.
pub fn describe_missing_sample_data(searched: &[std::path::PathBuf]) -> String {
    let places: Vec<String> = searched.iter().map(|p| p.display().to_string()).collect();
    format!(
        "The sample database was not found in the sample-data folder next to the app. Reinstall Plugable Chat. Looked in: {}",
        places.join("; ")
    )
}

/// Find the demo's `sample-data` directory (the one holding the sample database), logging loudly when it
/// cannot be found.
pub fn find_sample_data_dir() -> Option<std::path::PathBuf> {
    let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf()));
    let cwd = std::env::current_dir().ok();
    let candidates = sample_data_candidates(exe_dir.as_deref(), cwd.as_deref());
    match resolve_sample_data_dir(&candidates) {
        Ok(dir) => Some(dir),
        Err(searched) => {
            eprintln!("[DemoDatabase] ERROR: {}", describe_missing_sample_data(&searched));
            None
        }
    }
}

/// `Some(explanation)` when the demo database cannot be located; surfaced to the user when
/// the demo source is enabled instead of silently using stale settings.
pub fn demo_data_problem() -> Option<String> {
    let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf()));
    let cwd = std::env::current_dir().ok();
    let candidates = sample_data_candidates(exe_dir.as_deref(), cwd.as_deref());
    resolve_sample_data_dir(&candidates)
        .err()
        .map(|searched| describe_missing_sample_data(&searched))
}

/// Find the MCP Database Toolbox binary by searching PATH and common installation locations.
/// Returns the path to the toolbox binary if found, None otherwise.
pub fn find_toolbox_binary() -> Option<String> {
    let bundled = crate::toolbox_install::bundled_toolbox_candidate_paths();
    if let Some(path) = first_app_owned_toolbox(&bundled, &crate::toolbox_install::installed_toolbox_path()) {
        println!("[Settings] Found app-managed toolbox: {}", path.display());
        return Some(path.to_string_lossy().to_string());
    }

    // First, try to find it in PATH using which/where
    #[cfg(windows)]
    let which_result = std::process::Command::new("where.exe")
        .arg("toolbox")
        .hide_console_window()
        .output();
    
    #[cfg(not(windows))]
    let which_result = std::process::Command::new("which")
        .arg("toolbox")
        .hide_console_window()
        .output();
    
    if let Ok(output) = which_result {
        if output.status.success() {
            let path = String::from_utf8_lossy(&output.stdout)
                .lines()
                .next()
                .map(|s| s.trim().to_string());
            if let Some(p) = path {
                if !p.is_empty() && std::path::Path::new(&p).exists() {
                    println!("[Settings] Found toolbox in PATH: {}", p);
                    return Some(p);
                }
            }
        }
    }
    
    // Fall back to common installation locations
    let common_paths: &[&str] = &[
        #[cfg(target_os = "macos")]
        "/opt/homebrew/bin/toolbox",
        #[cfg(target_os = "macos")]
        "/usr/local/bin/toolbox",
        #[cfg(target_os = "linux")]
        "/usr/local/bin/toolbox",
        #[cfg(target_os = "linux")]
        "/usr/bin/toolbox",
        #[cfg(windows)]
        "C:\\Program Files\\toolbox\\toolbox.exe",
        #[cfg(windows)]
        "C:\\toolbox\\toolbox.exe",
    ];
    
    for path in common_paths {
        if std::path::Path::new(path).exists() {
            println!("[Settings] Found toolbox at common location: {}", path);
            return Some(path.to_string());
        }
    }
    
    // Also check if Go binaries directory contains it (common for `go install`)
    if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
        let go_bin_path = std::path::Path::new(&home).join("go").join("bin").join(
            #[cfg(windows)]
            "toolbox.exe",
            #[cfg(not(windows))]
            "toolbox",
        );
        if go_bin_path.exists() {
            let path_str = go_bin_path.to_string_lossy().to_string();
            println!("[Settings] Found toolbox in Go bin: {}", path_str);
            return Some(path_str);
        }
    }
    
    println!("[Settings] Toolbox binary not found - user must configure path manually");
    None
}

/// The app's own toolbox: the installer's copy before one an earlier version downloaded. Both are the
/// pinned version, but only the installer's is signed, and Smart App Control blocks the other.
fn first_app_owned_toolbox(bundled: &[std::path::PathBuf], downloaded: &std::path::Path) -> Option<std::path::PathBuf> {
    let found = bundled.iter().map(|p| p.as_path()).chain([downloaded]).find(|p| p.is_file())?;
    Some(found.canonicalize().unwrap_or_else(|_| found.to_path_buf()))
}

/// The program that serves `source`, repairing a path that cannot work here.
///
/// rc3 (Pat): the settings screen saved a Homebrew path for every new source, on Windows too. A
/// toolbox path that does not exist is replaced by the toolbox this computer has; any other command
/// is the user's own and is left alone.
pub fn resolve_toolbox_command(source: &DatabaseSourceConfig) -> Option<String> {
    let command = source.command.as_deref().map(str::trim).filter(|c| !c.is_empty());
    if source.transport != Transport::Stdio || crate::actors::native_sqlite::is_native(source) {
        return command.filter(|c| !is_stale_toolbox_path(c)).map(String::from);
    }
    match command {
        // A source set up before the installer carried the toolbox still names the downloaded copy.
        Some(c) if !is_stale_toolbox_path(c) && !is_downloaded_toolbox(c) => Some(c.to_string()),
        _ => find_toolbox_binary(),
    }
}

fn is_downloaded_toolbox(command: &str) -> bool {
    let downloaded = crate::toolbox_install::installed_toolbox_path();
    let command = std::path::Path::new(command);
    command == downloaded || downloaded.canonicalize().is_ok_and(|d| d == command)
}

/// A full path to a toolbox that is not on this computer. Both separators count, because a settings
/// file can come from another system.
fn is_stale_toolbox_path(command: &str) -> bool {
    let Some((_, file)) = command.rsplit_once(['/', '\\']) else { return false };
    file.to_ascii_lowercase().starts_with("toolbox") && !std::path::Path::new(command).is_file()
}

/// The sample database that ships with the app, off until the user turns it on.
pub fn default_demo_database_source() -> DatabaseSourceConfig {
    let mut source = DatabaseSourceConfig::new(
        EMBEDDED_DEMO_SOURCE_ID.to_string(),
        "Sample store".to_string(),
        SupportedDatabaseKind::Sqlite,
    );
    source.enabled = false;
    source.auto_approve_tools = true;
    source.defer_tools = false; // Demo tables should be immediately visible
    source.sql_dialect = Some("SQLite".to_string());
    source
}

/// A SQLite file the app reads itself, named after the file.
pub fn sqlite_file_source(id: &str, path: &str) -> DatabaseSourceConfig {
    let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let name = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
    let mut source = DatabaseSourceConfig::new(id.to_string(), name.to_string(), SupportedDatabaseKind::Sqlite);
    source.enabled = true;
    source.auto_approve_tools = true;
    source.env.insert("SQLITE_DATABASE".to_string(), path.to_string());
    source.sql_dialect = Some("SQLite".to_string());
    source
}

/// Set when an upgrade replaced a sample that was switched on: its remembered tables describe the
/// old database, so startup reads the tables again.
pub static SAMPLE_REPLACED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Check if a database source is the embedded demo database
pub fn is_embedded_demo_source(source_id: &str) -> bool {
    source_id == EMBEDDED_DEMO_SOURCE_ID
}

/// Add the dev MCP test server if it is missing. `--enable-mcp-test` asks for it by name, so it
/// works in a release build too.
pub fn ensure_dev_test_server(settings: &mut AppSettings) {
    if !settings.mcp_servers.iter().any(|s| s.id == DEV_TEST_SERVER_ID) {
        println!("Adding default MCP test server to settings");
        settings.mcp_servers.insert(0, default_mcp_test_server());
    }
}

const DEV_TEST_SERVER_ID: &str = "mcp-test-server";

/// Maintain existing sample connections without seeding new ones. Ensure the dev test
/// server is present in dev builds only.
pub fn ensure_default_servers(settings: &mut AppSettings) {
    ensure_default_servers_for(settings, !cfg!(debug_assertions));
}

pub fn ensure_default_servers_for(settings: &mut AppSettings, release_build: bool) {
    if release_build {
        // An earlier install may have saved our test server. It builds from source with `cargo`, so it
        // can never start on a user's computer, even turned on (rc3, Pat). `--enable-mcp-test` still
        // adds it after this. A server the user added has its own id and is never touched.
        settings.mcp_servers.retain(|s| s.id != DEV_TEST_SERVER_ID);
    } else {
        ensure_dev_test_server(settings);
    }

    for source in &mut settings.database_toolbox.sources {
        if is_embedded_demo_source(&source.id) {
            // Only releases before the store sample saved launch arguments for it.
            if source.enabled && !source.args.is_empty() {
                SAMPLE_REPLACED.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            // Saved by a release whose sample was a different database read by the toolbox.
            *source = DatabaseSourceConfig { enabled: source.enabled, ..default_demo_database_source() };
        } else if source.transport == Transport::Stdio {
            source.command = resolve_toolbox_command(source);
        }
    }
    // A table of the old sample that no longer exists; the model would keep asking for it.
    settings
        .always_on_tables
        .retain(|t| !(is_embedded_demo_source(&t.source_id) && t.table_fq_name == "main.chicago_crimes"));
}

/// Get the path to the config file.
///
/// Uses platform-standard config directories:
/// - macOS: `~/Library/Application Support/plugable-chat/config.json`
/// - Windows: `%APPDATA%\plugable-chat\config.json`
pub fn get_settings_path() -> PathBuf {
    crate::paths::get_config_dir().join("config.json")
}

/// Get the path to the application data directory (for LanceDB, caches, etc.)
///
/// Deprecated: Use `crate::paths::get_data_dir()` directly for new code.
/// This is kept for backward compatibility.
pub fn get_app_data_dir() -> PathBuf {
    crate::paths::get_data_dir()
}

/// Load settings from the config file
pub async fn load_settings() -> AppSettings {
    let config_path = get_settings_path();

    let (mut settings, raw_json) = match fs::read_to_string(&config_path).await {
        Ok(contents) => {
            let s = match serde_json::from_str::<AppSettings>(&contents) {
                Ok(settings) => {
                    println!("Settings loaded from {:?}", config_path);
                    settings
                }
                Err(e) => {
                    println!("Failed to parse settings: {}, using defaults", e);
                    AppSettings::default()
                }
            };
            let v = serde_json::from_str::<serde_json::Value>(&contents).ok();
            (s, v)
        }
        Err(e) => {
            println!(
                "No config file found at {:?}: {}, using defaults",
                config_path, e
            );
            (AppSettings::default(), None)
        }
    };

    // Perform migration from legacy boolean flags if they exist in the raw JSON
    if let Some(obj) = raw_json.and_then(|v| v.as_object().cloned()) {
        let mut always_on = settings.always_on_builtin_tools.clone();
        
        // Map legacy field names/aliases to tool names
        let legacy_map = [
            ("tool_search_enabled", "tool_search"),
            ("python_execution_enabled", "python_execution"),
            ("code_execution_enabled", "python_execution"),
            ("schema_search_enabled", "schema_search"),
            ("search_schemas_enabled", "schema_search"),
            ("sql_select_enabled", "sql_select"),
            ("execute_sql_enabled", "sql_select"),
        ];

        let mut migrated = false;
        for (field, tool) in legacy_map {
            if obj.get(field).and_then(|v| v.as_bool()).unwrap_or(false) {
                if !always_on.contains(&tool.to_string()) {
                    always_on.push(tool.to_string());
                    migrated = true;
                    println!("Migrated legacy tool flag: {} -> always_on_builtin_tools", field);
                }
            }
        }
        
        if migrated {
            settings.always_on_builtin_tools = always_on;
        }
    }

    // Normalize tool format config after load
    settings.tool_call_formats.normalize();

    settings.repair_databases_not_given_to_chats();

    // Ensure default servers exist (migration)
    ensure_default_servers(&mut settings);

    settings
}

static SETTINGS_EPHEMERAL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `--ephemeral`: this launch never writes the saved config file (launch overrides would otherwise
/// be saved along with the rest of the in-memory settings the first time anything saves).
pub fn set_ephemeral(ephemeral: bool) {
    SETTINGS_EPHEMERAL.store(ephemeral, std::sync::atomic::Ordering::SeqCst);
}

pub fn is_ephemeral() -> bool {
    SETTINGS_EPHEMERAL.load(std::sync::atomic::Ordering::SeqCst)
}

/// Save settings to the config file
pub async fn save_settings(settings: &AppSettings) -> Result<(), String> {
    save_settings_to(&get_settings_path(), settings, is_ephemeral()).await
}

/// Write `settings` to `config_path` unless this launch is ephemeral.
pub async fn save_settings_to(config_path: &std::path::Path, settings: &AppSettings, ephemeral: bool) -> Result<(), String> {
    if ephemeral {
        println!("Settings not saved (ephemeral launch)");
        return Ok(());
    }

    // Ensure the directory exists
    if let Some(parent) = config_path.parent() {
        fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("Failed to create config directory: {}", e))?;
    }

    let contents = serde_json::to_string_pretty(settings)
        .map_err(|e| format!("Failed to serialize settings: {}", e))?;

    fs::write(config_path, contents)
        .await
        .map_err(|e| format!("Failed to write config file: {}", e))?;

    println!("Settings saved to {:?}", config_path);
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_config_saved_as_sse_loads_as_http_and_is_written_back_as_http() {
        let old: McpServerConfig = serde_json::from_str(
            r#"{"id":"a","name":"a","enabled":true,"transport":{"type":"sse","url":"http://box:8787/mcp"}}"#,
        )
        .unwrap();
        assert_eq!(old.transport, Transport::Http { url: "http://box:8787/mcp".to_string() });
        let written = serde_json::to_value(&old).unwrap();
        assert_eq!(written["transport"], serde_json::json!({"type": "http", "url": "http://box:8787/mcp"}));
        let again: McpServerConfig = serde_json::from_value(written).unwrap();
        assert_eq!(again.transport, old.transport);
    }

    #[test]
    fn a_config_with_no_transport_is_stdio() {
        let c: McpServerConfig = serde_json::from_str(r#"{"id":"a","name":"a","enabled":true,"command":"x"}"#).unwrap();
        assert_eq!(c.transport, Transport::Stdio);
        assert_eq!(serde_json::to_value(&c.transport).unwrap(), serde_json::json!({"type": "stdio"}));
    }

    use super::*;

    #[tokio::test]
    async fn an_ephemeral_launch_writes_nothing_and_a_normal_one_does() {
        let dir = std::env::temp_dir().join(format!("plugable-ephemeral-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("config.json");
        save_settings_to(&path, &AppSettings::default(), true).await.unwrap();
        assert!(!path.exists(), "an ephemeral launch must not create the config file");
        save_settings_to(&path, &AppSettings::default(), false).await.unwrap();
        assert!(path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_default_settings() {
        let settings = AppSettings::default();
        assert!(!settings.system_prompt.is_empty());
        // Default settings include the mcp-test-server (disabled by default)
        assert!(settings
            .mcp_servers
            .iter()
            .any(|s| s.id == "mcp-test-server"));
        assert!(
            !settings
                .mcp_servers
                .iter()
                .find(|s| s.id == "mcp-test-server")
                .unwrap()
                .enabled
        );
        assert!(settings.tool_system_prompts.is_empty());
        // python tool calling defaults
        assert!(settings.python_tool_calling_enabled);
        assert!(!settings.legacy_tool_call_format_enabled);
        assert_eq!(
            settings.tool_search_max_results,
            default_tool_search_max_results()
        );
        assert!(!settings.tool_use_examples_enabled);
        assert_eq!(
            settings.tool_use_examples_max,
            default_tool_use_examples_max()
        );
        assert_eq!(settings.tool_call_formats, ToolCallFormatConfig::default());
        assert_eq!(settings.chat_format_default, default_chat_format());
        assert!(settings.chat_format_overrides.is_empty());
        assert!(settings.always_on_builtin_tools.is_empty());
    }

    #[test]
    fn test_serialize_deserialize() {
        let mut settings = AppSettings::default();
        settings.mcp_servers.push(McpServerConfig {
            id: "test-1".to_string(),
            name: "Test Server".to_string(),
            enabled: true,
            transport: Transport::Stdio,
            command: Some("node".to_string()),
            args: vec!["server.js".to_string()],
            env: HashMap::from([("DEBUG".to_string(), "true".to_string())]),
            auto_approve_tools: false,
            defer_tools: true,
            python_name: Some("test_server".to_string()),
            is_database_source: false,
            request_timeout_secs: None,
            credential_id: None,
        });

        let json = serde_json::to_string(&settings).unwrap();
        let parsed: AppSettings = serde_json::from_str(&json).unwrap();

        assert_eq!(settings.system_prompt, parsed.system_prompt);
        assert_eq!(settings.mcp_servers.len(), parsed.mcp_servers.len());
        assert_eq!(settings.mcp_servers[0].id, parsed.mcp_servers[0].id);
        assert_eq!(settings.tool_call_formats, parsed.tool_call_formats);
        assert_eq!(settings.chat_format_default, parsed.chat_format_default);
        assert_eq!(settings.chat_format_overrides, parsed.chat_format_overrides);
        assert_eq!(settings.always_on_builtin_tools, parsed.always_on_builtin_tools);
    }

    #[test]
    fn test_app_settings_includes_database_toolbox() {
        let settings = AppSettings::default();
        assert!(!settings.database_toolbox.enabled);
        assert!(settings.always_on_builtin_tools.is_empty());
    }

    #[tokio::test]
    async fn test_load_settings_migration() {
        // Create a temporary config file with legacy flags
        // Use the actual config path from the paths module
        let config_path = get_settings_path();
        let config_dir = config_path.parent().unwrap().to_path_buf();
        
        // Backup existing config if it exists
        let backup_path = config_dir.join("config.json.bak");
        let has_existing = config_path.exists();
        if has_existing {
            fs::copy(&config_path, &backup_path).await.unwrap();
        } else {
            fs::create_dir_all(&config_dir).await.unwrap();
        }

        let legacy_json = r#"{
            "system_prompt": "test prompt",
            "tool_search_enabled": true,
            "python_execution_enabled": false,
            "search_schemas_enabled": true,
            "execute_sql_enabled": true,
            "always_on_builtin_tools": ["python_execution"]
        }"#;
        
        fs::write(&config_path, legacy_json).await.unwrap();

        // Load settings - should migrate flags
        let settings = load_settings().await;

        // Verify migration
        assert!(settings.always_on_builtin_tools.contains(&"tool_search".to_string()));
        assert!(settings.always_on_builtin_tools.contains(&"python_execution".to_string()));
        assert!(settings.always_on_builtin_tools.contains(&"schema_search".to_string()));
        assert!(settings.always_on_builtin_tools.contains(&"sql_select".to_string()));
        assert_eq!(settings.always_on_builtin_tools.len(), 4);

        // Cleanup: restore or remove
        if has_existing {
            fs::rename(&backup_path, &config_path).await.unwrap();
        } else {
            fs::remove_file(&config_path).await.unwrap();
        }
    }
}

#[cfg(test)]
mod demo_data_lookup_tests {
    use super::*;
    use std::path::PathBuf;

    fn make_data_dir(root: &std::path::Path, rel: &str) -> PathBuf {
        let dir = root.join(rel);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(SAMPLE_DATABASE), b"x").unwrap();
        dir
    }

    #[test]
    fn the_folder_next_to_the_app_beats_the_working_directory() {
        let root = tempfile::tempdir().unwrap();
        let shipped = make_data_dir(root.path(), "app/sample-data");
        let _cwd_copy = make_data_dir(root.path(), "elsewhere/sample-data");
        let candidates = sample_data_candidates(
            Some(&root.path().join("app")),
            Some(&root.path().join("elsewhere")),
        );
        let found = resolve_sample_data_dir(&candidates).unwrap();
        assert_eq!(found, shipped.canonicalize().unwrap());
    }

    #[test]
    fn resources_subfolder_and_macos_bundle_layouts_are_found() {
        let root = tempfile::tempdir().unwrap();
        let res = make_data_dir(root.path(), "app/resources/sample-data");
        let c = sample_data_candidates(Some(&root.path().join("app")), None);
        assert_eq!(resolve_sample_data_dir(&c).unwrap(), res.canonicalize().unwrap());

        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("Contents/MacOS")).unwrap();
        let mac = make_data_dir(root.path(), "Contents/Resources/sample-data");
        let c = sample_data_candidates(Some(&root.path().join("Contents/MacOS")), None);
        assert_eq!(resolve_sample_data_dir(&c).unwrap(), mac.canonicalize().unwrap());
    }

    #[test]
    fn a_folder_without_the_sample_database_is_skipped() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("app/sample-data")).unwrap();
        let good = make_data_dir(root.path(), "app/resources/sample-data");
        let c = sample_data_candidates(Some(&root.path().join("app")), None);
        assert_eq!(resolve_sample_data_dir(&c).unwrap(), good.canonicalize().unwrap());
    }

    #[test]
    fn missing_data_fails_with_every_searched_path_named() {
        let root = tempfile::tempdir().unwrap();
        let c = sample_data_candidates(Some(&root.path().join("app")), Some(&root.path().join("cwd")));
        let searched = resolve_sample_data_dir(&c).unwrap_err();
        let msg = describe_missing_sample_data(&searched);
        assert!(msg.contains("The sample database was not found") && msg.contains("Reinstall"));
        assert!(msg.contains(&root.path().join("app").join("sample-data").display().to_string()));
        assert!(msg.contains(&root.path().join("cwd").join("sample-data").display().to_string()));
    }

    #[test]
    fn first_run_flag_defaults_to_false_for_existing_config_files() {
        let old_config = r#"{"selected_model": null}"#;
        let s: AppSettings = serde_json::from_str(old_config).unwrap();
        assert!(!s.first_run_completed);
        let mut done = s.clone();
        done.first_run_completed = true;
        let round: AppSettings = serde_json::from_str(&serde_json::to_string(&done).unwrap()).unwrap();
        assert!(round.first_run_completed);
    }

    #[test]
    fn the_tool_chosen_in_the_drop_down_survives_a_save_and_an_old_config_without_it_still_loads() {
        let old: AppSettings = serde_json::from_str(r#"{"selected_model": "phi-4-mini"}"#).unwrap();
        assert_eq!(old.selected_direct_tool, None);
        assert!(!serde_json::to_string(&old).unwrap().contains("selected_direct_tool"), "nothing is written until a tool is chosen");
        let mut chosen = old.clone();
        chosen.selected_direct_tool = Some(SelectedDirectTool { server_id: "iq".into(), tool_name: "ask".into() });
        let round: AppSettings = serde_json::from_str(&serde_json::to_string(&chosen).unwrap()).unwrap();
        assert_eq!(round.selected_direct_tool, chosen.selected_direct_tool);
        assert_eq!(round.selected_model.as_deref(), Some("phi-4-mini"), "choosing a tool leaves the model selection alone");
    }
}

#[cfg(test)]
mod backend_choice_tests {
    use super::FoundryBackendKind::{self, CliHttp, Sdk};

    #[test]
    fn env_override_values() {
        for (env, setting, want) in [
            (None, Sdk, Sdk),
            (Some(""), Sdk, Sdk),
            (Some("sdk"), CliHttp, Sdk),
            (Some("cli_http"), Sdk, CliHttp),
            (Some(" CLI "), Sdk, CliHttp),
            (Some("Http"), Sdk, CliHttp),
            (Some("garbage"), CliHttp, CliHttp),
            (Some("garbage"), Sdk, Sdk),
        ] {
            assert_eq!(FoundryBackendKind::resolve_with(setting, env), want, "{env:?} {setting:?}");
        }
    }

    #[test]
    fn cli_backend_without_the_cli_falls_back_to_the_sdk_with_a_notice() {
        let (kind, notice) = CliHttp.effective(false);
        assert_eq!(kind, Sdk);
        assert!(notice.unwrap().contains("built-in engine"));
    }

    #[test]
    fn other_combinations_are_left_alone() {
        assert_eq!(CliHttp.effective(true), (CliHttp, None));
        assert_eq!(Sdk.effective(true), (Sdk, None));
        assert_eq!(Sdk.effective(false), (Sdk, None));
    }
}

// rc18 (Pat): a fresh install listed a dev-only MCP server ("mcp_test_server", command `cargo`), and enabling it
// failed with "cargo: program not found" on a machine that has no Rust toolchain.
#[cfg(test)]
mod dev_server_seed_tests {
    use super::*;

    fn dev_ids(settings: &AppSettings) -> Vec<String> {
        settings.mcp_servers.iter().filter(|s| s.id == "mcp-test-server").map(|s| s.id.clone()).collect()
    }

    #[test]
    fn a_release_build_seeds_no_dev_servers_and_a_dev_build_seeds_the_test_server() {
        assert!(seeded_dev_servers(true).is_empty());
        assert_eq!(seeded_dev_servers(false).iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["mcp-test-server"]);
    }

    #[test]
    fn release_defaults_have_no_dev_servers() {
        let mut settings = AppSettings::defaults_for_build(true);
        assert!(settings.mcp_servers.is_empty());
        ensure_default_servers_for(&mut settings, true);
        assert!(settings.database_toolbox.sources.is_empty());
        assert!(dev_ids(&settings).is_empty(), "{:?}", settings.mcp_servers.iter().map(|s| &s.id).collect::<Vec<_>>());
    }

    #[test]
    fn a_release_build_removes_the_unused_dev_server_that_an_earlier_install_saved() {
        let mut settings = AppSettings::default();
        settings.mcp_servers = seeded_dev_servers(false);
        ensure_default_servers_for(&mut settings, true);
        assert!(dev_ids(&settings).is_empty());
    }

    // rc3 (Pat): the saved test server was turned on, so an upgrade kept it, and every start failed on `cargo`.
    #[test]
    fn an_upgrade_removes_our_test_server_even_when_on_and_keeps_the_users_own() {
        let mut settings = AppSettings::default();
        settings.mcp_servers = seeded_dev_servers(false);
        settings.mcp_servers[0].enabled = true;
        let mut own = McpServerConfig::new("mine".into(), "Mine".into());
        own.enabled = true;
        own.command = Some("cargo".into());
        settings.mcp_servers.push(own);
        ensure_default_servers_for(&mut settings, true);
        assert_eq!(settings.mcp_servers.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["mine"]);
        ensure_dev_test_server(&mut settings);
        assert_eq!(dev_ids(&settings).len(), 1, "--enable-mcp-test still works in a release build");
    }

    // rc3 (Pat): settings written on Windows held a Mac path for the toolbox.
    /// rc3 left an unsigned toolbox in the user's folder; Smart App Control blocks it, so the signed one must win.
    #[test]
    fn the_toolbox_from_the_installer_is_used_before_a_downloaded_one() {
        let dir = tempfile::tempdir().unwrap();
        let (beside_app, downloaded) = (dir.path().join("app-toolbox"), dir.path().join("old-toolbox"));
        let bundled = vec![dir.path().join("absent"), beside_app.clone()];
        assert_eq!(first_app_owned_toolbox(&bundled, &downloaded), None);
        std::fs::write(&downloaded, "old").unwrap();
        assert_eq!(first_app_owned_toolbox(&bundled, &downloaded), downloaded.canonicalize().ok());
        std::fs::write(&beside_app, "signed").unwrap();
        assert_eq!(first_app_owned_toolbox(&bundled, &downloaded), beside_app.canonicalize().ok());
        let saved = crate::toolbox_install::installed_toolbox_path();
        assert!(is_downloaded_toolbox(&saved.to_string_lossy()) && !is_downloaded_toolbox("my-server"));
    }

    #[test]
    fn an_upgrade_repairs_a_toolbox_path_from_another_computer() {
        let stale = "/opt/homebrew/bin/no-such-folder/toolbox";
        let mut settings = AppSettings::default();
        let source = |id: &str, kind, command: &str| {
            let mut s = DatabaseSourceConfig::new(id.into(), id.into(), kind);
            s.enabled = true;
            s.command = Some(command.into());
            s
        };
        settings.database_toolbox.sources = vec![
            source("New sqlite Source", SupportedDatabaseKind::Sqlite, stale),
            source("warehouse", SupportedDatabaseKind::Postgres, stale),
            source("windows", SupportedDatabaseKind::Postgres, "C:\\gone\\toolbox.exe"),
            source("own", SupportedDatabaseKind::Postgres, "my-server"),
            source(EMBEDDED_DEMO_SOURCE_ID, SupportedDatabaseKind::Sqlite, stale),
        ];
        settings.database_toolbox.sources[4].args = vec!["--tools-file".into(), "/old/demo-tools.yaml".into()];
        ensure_default_servers_for(&mut settings, true);
        let sources = &settings.database_toolbox.sources;
        let installed = find_toolbox_binary();
        assert_eq!(sources[0].command, None);
        assert_eq!(sources[1].command, installed);
        assert_eq!(sources[2].command, installed);
        assert_eq!(sources[3].command.as_deref(), Some("my-server"));
        assert!(sources[4].enabled && sources[4].args.is_empty() && sources[4].command.is_none());
        assert_eq!(sources.len(), 5, "nothing the user set up is removed");
    }

    /// The same file drives the clean-host `upgrade-over-old` scenario.
    #[test]
    fn settings_saved_by_rc3_open_with_a_working_sample_and_no_test_server() {
        let mut settings: AppSettings = serde_json::from_str(include_str!("../../scripts/ci/rc3-settings.json")).unwrap();
        ensure_default_servers_for(&mut settings, true);
        assert_eq!(settings.mcp_servers.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["users-own"]);
        assert!(settings.always_on_tables.is_empty(), "the old sample's table no longer exists");
        assert!(SAMPLE_REPLACED.load(std::sync::atomic::Ordering::SeqCst), "startup must read the new sample's tables");
        let routes: Vec<_> = settings.database_toolbox.sources.iter().map(crate::actors::native_sqlite::route).collect();
        assert!(matches!(&routes[0], crate::actors::native_sqlite::SqliteRoute::File(p) if p.ends_with(SAMPLE_DATABASE)));
        assert!(matches!(&routes[1], crate::actors::native_sqlite::SqliteRoute::Incomplete(why) if why.contains("Open SQLite file")));
        assert!(settings.database_toolbox.sources.iter().all(|s| s.command.is_none()));
    }

    /// The clicks in the guide: Try sample data, Add sample store, Use databases, the store's switch, Refresh. Every
    /// automated run used `--enable-demo-db`, which set the tool as well, so none of them saw it missing.
    #[test]
    fn turning_a_database_on_by_hand_gives_it_to_chats() {
        let mut settings = AppSettings::default();
        let mut config = DatabaseToolboxConfig { enabled: true, sources: vec![DatabaseSourceConfig { enabled: false, ..default_demo_database_source() }], ..Default::default() };
        settings.set_databases(config.clone());
        assert!(!settings.is_builtin_always_on("sql_select"), "no database is on yet");
        config.sources[0].enabled = true;
        settings.set_databases(config.clone());
        assert!(settings.chats_read_databases() && settings.should_run_internal_schema_search());

        settings.always_on_builtin_tools.clear();
        settings.set_databases(config.clone());
        assert!(!settings.is_builtin_always_on("sql_select"), "turning the tool off by hand survives an unrelated save");
        config.enabled = false;
        settings.set_databases(config.clone());
        config.enabled = true;
        settings.set_databases(config);
        assert!(settings.is_builtin_always_on("sql_select"), "Use databases was turned on again");
    }

    #[test]
    fn a_database_left_on_by_an_older_release_is_given_to_chats_once() {
        let old = AppSettings { database_toolbox: DatabaseToolboxConfig { enabled: true, sources: vec![DatabaseSourceConfig { enabled: true, ..default_demo_database_source() }], ..Default::default() }, ..Default::default() };
        let mut json = serde_json::to_value(&old).unwrap();
        json.as_object_mut().unwrap().remove("databases_given_to_chats");
        let mut settings: AppSettings = serde_json::from_value(json).unwrap();
        settings.repair_databases_not_given_to_chats();
        assert!(settings.is_builtin_always_on("sql_select"));
        settings.always_on_builtin_tools.clear();
        settings.repair_databases_not_given_to_chats();
        assert!(!settings.is_builtin_always_on("sql_select"), "only once");
    }

    #[test]
    fn the_mcp_host_is_never_asked_to_start_a_program_for_a_sqlite_file() {
        let mut settings = AppSettings::default();
        settings.always_on_builtin_tools.push("sql_select".into());
        settings.database_toolbox.enabled = true;
        for (id, kind) in [("file", SupportedDatabaseKind::Sqlite), ("warehouse", SupportedDatabaseKind::Bigquery)] {
            let mut s = DatabaseSourceConfig::new(id.into(), id.into(), kind);
            s.enabled = true;
            settings.database_toolbox.sources.push(s);
        }
        let on = |configs: Vec<McpServerConfig>| {
            configs.into_iter().filter(|c| c.enabled && c.is_database_source).map(|c| c.id).collect::<Vec<_>>()
        };
        assert_eq!(on(settings.get_all_mcp_configs()), ["file", "warehouse"], "the chat still sees it as a source");
        assert_eq!(on(settings.get_mcp_configs_to_start()), ["warehouse"]);
    }

    #[test]
    fn a_dev_build_still_adds_the_test_server_when_missing() {
        let mut settings = AppSettings::defaults_for_build(false);
        settings.mcp_servers.clear();
        ensure_default_servers_for(&mut settings, false);
        assert_eq!(dev_ids(&settings).len(), 1);
    }
}
