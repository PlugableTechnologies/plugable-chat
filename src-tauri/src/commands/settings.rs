//! Settings management Tauri commands.
//!
//! Commands for managing application settings, MCP server configurations,
//! system prompts, tool formats, and various feature toggles.

use crate::agentic_state;
use crate::app_state::{
    ActorHandles, EmbeddingModelState, LaunchConfigState, SettingsState, SettingsStateMachineState,
};
use crate::protocol::McpHostMsg;
use crate::settings::{
    self, enforce_python_name, AppSettings, ChatFormatName, McpServerConfig, ToolCallFormatConfig,
};
use crate::state_machine::{AgenticStateMachine, StatePreview};
use python_sandbox::sandbox::ALLOWED_MODULES as PYTHON_ALLOWED_MODULES;
use tauri::State;
use tokio::sync::oneshot;

use super::database::refresh_database_schemas_for_config;

/// Build a consistent key for tool-specific settings
pub fn tool_prompt_key(server_id: &str, tool_name: &str) -> String {
    format!("{}::{}", server_id, tool_name)
}

/// Get current application settings
#[tauri::command]
pub async fn get_settings(settings_state: State<'_, SettingsState>) -> Result<AppSettings, String> {
    let guard = settings_state.settings.read().await;
    Ok(guard.clone())
}

/// Get the default MCP test server configuration
#[tauri::command]
pub fn get_default_mcp_test_server() -> McpServerConfig {
    settings::default_mcp_test_server()
}

/// Get list of Python modules allowed in the sandbox
#[tauri::command]
pub fn get_python_allowed_imports() -> Vec<String> {
    PYTHON_ALLOWED_MODULES
        .iter()
        .map(|m| m.to_string())
        .collect()
}

/// Save application settings
#[tauri::command]
pub async fn save_app_settings(
    new_settings: AppSettings,
    settings_state: State<'_, SettingsState>,
    settings_sm_state: State<'_, SettingsStateMachineState>,
    launch_config: State<'_, LaunchConfigState>,
) -> Result<(), String> {
    let mut normalized = new_settings;
    normalized.tool_call_formats.normalize();

    // Hold the write lock across the save so a concurrent `mark_first_run_complete` cannot
    // interleave between the merge below and the write.
    let mut guard = settings_state.settings.write().await;
    // One-way flag: a client that sends a stale copy of the settings must not un-complete it.
    normalized.first_run_completed = normalized.first_run_completed || guard.first_run_completed;
    // Proxy, mirror and model folder change only through `save_network_settings`: a client that
    // does not know these fields (an older copy of the settings) must not erase them.
    normalized.network = guard.network.clone();

    // Save to file
    settings::save_settings(&normalized).await?;

    // Update in-memory state
    *guard = normalized.clone();

    // Refresh the SettingsStateMachine (Tier 1)
    let mut sm_guard = settings_sm_state.machine.write().await;
    let mode_changed = sm_guard.refresh(&normalized, &launch_config.tool_filter);
    if mode_changed {
        println!(
            "[SettingsStateMachine] Mode updated after settings save: {}",
            sm_guard.operational_mode().name()
        );
    }

    Ok(())
}

/// Record that first-run setup is finished so the welcome message is not shown again.
#[tauri::command]
pub async fn mark_first_run_complete(settings_state: State<'_, SettingsState>) -> Result<(), String> {
    let mut guard = settings_state.settings.write().await;
    if guard.first_run_completed {
        return Ok(());
    }
    guard.first_run_completed = true;
    settings::save_settings(&guard).await
}

/// Add a new MCP server configuration
#[tauri::command]
pub async fn add_mcp_server(
    mut config: McpServerConfig,
    settings_state: State<'_, SettingsState>,
    settings_sm_state: State<'_, SettingsStateMachineState>,
    launch_config: State<'_, LaunchConfigState>,
) -> Result<(), String> {
    enforce_python_name(&mut config);

    let mut guard = settings_state.settings.write().await;

    // Check for duplicate ID
    if guard.mcp_servers.iter().any(|s| s.id == config.id) {
        return Err(format!("Server with ID '{}' already exists", config.id));
    }

    guard.mcp_servers.push(config);
    settings::save_settings(&guard).await?;

    // Refresh the SettingsStateMachine (Tier 1)
    let mut sm_guard = settings_sm_state.machine.write().await;
    sm_guard.refresh(&guard, &launch_config.tool_filter);

    Ok(())
}

/// If the server being saved is enabled and failed to start, mark it off in `servers` and return why.
/// A failure of some other server in the same sync is not this server's error.
pub fn turn_off_if_start_failed(
    servers: &mut [McpServerConfig],
    server_id: &str,
    sync_results: &[(String, Result<(), String>)],
) -> Option<String> {
    let error = sync_results.iter().find_map(|(id, r)| match r {
        Err(e) if id == server_id => Some(e.clone()),
        _ => None,
    })?;
    let server = servers.iter_mut().find(|s| s.id == server_id && s.enabled)?;
    server.enabled = false;
    Some(error)
}

// Rotate by writing a new entry. Keep the old credential until both connection and persistence succeed.
#[tauri::command]
pub async fn save_mcp_access_token(
    mut config: McpServerConfig,
    token: Option<String>,
    sign_in_id: Option<String>,
    settings_state: State<'_, SettingsState>,
    settings_sm_state: State<'_, SettingsStateMachineState>,
    launch_config: State<'_, LaunchConfigState>,
    handles: State<'_, ActorHandles>,
) -> Result<(), String> {
    crate::mcp_credentials::endpoint(&config)?;
    let token = match (token, sign_in_id) {
        (Some(token), None) => token,
        (None, Some(id)) => crate::mcp_oauth::take(&config, &id)?,
        _ => return Err("Choose one sign-in method.".into()),
    };
    let original = settings_state.settings.read().await.mcp_servers.iter()
        .find(|server| server.id == config.id).cloned().ok_or("Reopen Sources to refresh this connection.")?;
    if original.transport != config.transport || original.credential_id != config.credential_id {
        return Err("The server changed. Review the address and test again.".into());
    }
    config = original.clone();
    config.enabled = true;
    config.auto_approve_tools = false;
    config.credential_id = Some(uuid::Uuid::new_v4().to_string());
    let candidate = config.clone();
    tokio::task::spawn_blocking(move || crate::mcp_credentials::save(&candidate, &token))
        .await.map_err(|_| "Could not access the system credential store.")??;
    let result = update_mcp_server(config.clone(), settings_state, settings_sm_state, launch_config, handles).await;
    if result.is_err() {
        crate::mcp_credentials::forget(&config);
        return Err("Could not reconnect. Check the token and server address. The previous settings were kept.".into());
    }
    crate::mcp_credentials::forget(&original);
    Ok(())
}

/// Update an existing MCP server configuration
#[tauri::command]
pub async fn update_mcp_server(
    mut config: McpServerConfig,
    settings_state: State<'_, SettingsState>,
    settings_sm_state: State<'_, SettingsStateMachineState>,
    launch_config: State<'_, LaunchConfigState>,
    handles: State<'_, ActorHandles>,
) -> Result<(), String> {
    enforce_python_name(&mut config);
    let saved_server_id = config.id.clone();

    let (original, configs) = {
        let guard = settings_state.settings.read().await;
        let mut proposed = guard.clone();
        let server = proposed.mcp_servers.iter_mut().find(|s| s.id == saved_server_id)
            .ok_or_else(|| "Server not found. Reopen Settings.".to_string())?;
        let original = std::mem::replace(server, config.clone());
        (original, proposed.get_mcp_configs_to_start())
    };
    let sync = |configs| async {
        let (tx, rx) = oneshot::channel();
        handles.mcp_host_tx.send(McpHostMsg::SyncEnabledServers { configs, respond_to: tx })
            .await.map_err(|e| e.to_string())?;
        rx.await.map_err(|_| "MCP Host actor stopped.".to_string())
    };
    let results = sync(configs).await?;
    if let Some((_, Err(error))) = results.iter().find(|(id, _)| *id == saved_server_id) {
        return Err(error.clone());
    }
    let mut guard = settings_state.settings.write().await;
    let mut next = guard.clone();
    let result = if let Some(server) = next.mcp_servers.iter_mut().find(|s| **s == original) {
        *server = config;
        settings::save_settings(&next).await
    } else {
        Err("Connection changed while testing. Reopen Settings.".to_string())
    };
    if let Err(error) = result {
        let rollback = guard.get_mcp_configs_to_start();
        drop(guard);
        sync(rollback).await?;
        return Err(error.to_string());
    }
    *guard = next;
    settings_sm_state.machine.write().await.refresh(&guard, &launch_config.tool_filter);
    Ok(())
}

/// Remove an MCP server configuration
#[tauri::command]
pub async fn remove_mcp_server(
    server_id: String,
    settings_state: State<'_, SettingsState>,
    settings_sm_state: State<'_, SettingsStateMachineState>,
    launch_config: State<'_, LaunchConfigState>,
    handles: State<'_, ActorHandles>,
) -> Result<(), String> {
    let mut guard = settings_state.settings.write().await;

    let removed = guard.mcp_servers.iter().find(|s| s.id == server_id).cloned();
    let initial_len = guard.mcp_servers.len();
    guard.mcp_servers.retain(|s| s.id != server_id);
    let prefix = format!("{}::", server_id);
    guard
        .tool_system_prompts
        .retain(|key, _| !key.starts_with(&prefix));

    if guard.mcp_servers.len() < initial_len {
        settings::save_settings(&guard).await?;
        if let Some(server) = removed { crate::mcp_credentials::forget(&server); }

        // Refresh the SettingsStateMachine (Tier 1)
        let mut sm_guard = settings_sm_state.machine.write().await;
        sm_guard.refresh(&guard, &launch_config.tool_filter);

        // Explicitly disconnect the removed server
        let (tx, rx) = oneshot::channel();
        let _ = handles
            .mcp_host_tx
            .send(McpHostMsg::DisconnectServer {
                server_id: server_id.clone(),
                respond_to: tx,
            })
            .await;
        let _ = rx.await;

        Ok(())
    } else {
        Err(format!("Server with ID '{}' not found", server_id))
    }
}

/// Update the global system prompt
#[tauri::command]
pub async fn update_system_prompt(
    prompt: String,
    settings_state: State<'_, SettingsState>,
    settings_sm_state: State<'_, SettingsStateMachineState>,
    launch_config: State<'_, LaunchConfigState>,
) -> Result<(), String> {
    let mut guard = settings_state.settings.write().await;
    guard.system_prompt = prompt;
    settings::save_settings(&guard).await?;

    // Refresh the SettingsStateMachine (Tier 1)
    let mut sm_guard = settings_sm_state.machine.write().await;
    sm_guard.refresh(&guard, &launch_config.tool_filter);

    Ok(())
}

/// Update a tool-specific system prompt
#[tauri::command]
pub async fn update_tool_system_prompt(
    server_id: String,
    tool_name: String,
    prompt: String,
    settings_state: State<'_, SettingsState>,
    settings_sm_state: State<'_, SettingsStateMachineState>,
    launch_config: State<'_, LaunchConfigState>,
) -> Result<(), String> {
    let mut guard = settings_state.settings.write().await;
    let key = tool_prompt_key(&server_id, &tool_name);

    if prompt.trim().is_empty() {
        guard.tool_system_prompts.remove(&key);
    } else {
        guard.tool_system_prompts.insert(key, prompt);
    }

    settings::save_settings(&guard).await?;

    // Refresh the SettingsStateMachine (Tier 1)
    let mut sm_guard = settings_sm_state.machine.write().await;
    sm_guard.refresh(&guard, &launch_config.tool_filter);

    Ok(())
}

/// Update tool call format configuration
#[tauri::command]
pub async fn update_tool_call_formats(
    config: ToolCallFormatConfig,
    settings_state: State<'_, SettingsState>,
    settings_sm_state: State<'_, SettingsStateMachineState>,
    launch_config: State<'_, LaunchConfigState>,
) -> Result<(), String> {
    let mut normalized = config;
    normalized.normalize();
    let mut guard = settings_state.settings.write().await;
    guard.tool_call_formats = normalized.clone();
    settings::save_settings(&guard).await?;

    // Refresh the SettingsStateMachine (Tier 1)
    let mut sm_guard = settings_sm_state.machine.write().await;
    sm_guard.refresh(&guard, &launch_config.tool_filter);

    println!(
        "[Settings] tool_call_formats updated: primary={:?}, enabled={:?}",
        normalized.primary, normalized.enabled
    );
    Ok(())
}

/// Update chat format for a specific model
#[tauri::command]
pub async fn update_chat_format(
    model_id: String,
    format: ChatFormatName,
    settings_state: State<'_, SettingsState>,
    settings_sm_state: State<'_, SettingsStateMachineState>,
    launch_config: State<'_, LaunchConfigState>,
) -> Result<(), String> {
    let mut guard = settings_state.settings.write().await;

    // Store override only when different from default to keep config small
    if format == guard.chat_format_default {
        guard.chat_format_overrides.remove(&model_id);
    } else {
        guard.chat_format_overrides.insert(model_id.clone(), format);
    }

    settings::save_settings(&guard).await?;

    // Refresh the SettingsStateMachine (Tier 1)
    let mut sm_guard = settings_sm_state.machine.write().await;
    sm_guard.refresh(&guard, &launch_config.tool_filter);

    println!(
        "[Settings] chat_format updated: model_id={} format={:?}",
        model_id, format
    );
    Ok(())
}

/// Update RAG chunk minimum relevancy threshold
#[tauri::command]
pub async fn update_rag_chunk_min_relevancy(
    value: f32,
    settings_state: State<'_, SettingsState>,
    settings_sm_state: State<'_, SettingsStateMachineState>,
    launch_config: State<'_, LaunchConfigState>,
) -> Result<(), String> {
    let mut guard = settings_state.settings.write().await;
    guard.rag_chunk_min_relevancy = value;
    settings::save_settings(&guard).await?;

    // Refresh the SettingsStateMachine (Tier 1)
    let mut sm_guard = settings_sm_state.machine.write().await;
    sm_guard.refresh(&guard, &launch_config.tool_filter);

    println!("[Settings] rag_chunk_min_relevancy updated to: {}", value);
    Ok(())
}

/// Update schema relevancy threshold
#[tauri::command]
pub async fn update_schema_relevancy_threshold(
    value: f32,
    settings_state: State<'_, SettingsState>,
    settings_sm_state: State<'_, SettingsStateMachineState>,
    launch_config: State<'_, LaunchConfigState>,
) -> Result<(), String> {
    let mut guard = settings_state.settings.write().await;
    guard.schema_relevancy_threshold = value;
    settings::save_settings(&guard).await?;

    // Refresh the SettingsStateMachine (Tier 1)
    let mut sm_guard = settings_sm_state.machine.write().await;
    sm_guard.refresh(&guard, &launch_config.tool_filter);

    println!("[Settings] schema_relevancy_threshold updated to: {}", value);
    Ok(())
}

/// Update RAG dominant threshold
#[tauri::command]
pub async fn update_rag_dominant_threshold(
    value: f32,
    settings_state: State<'_, SettingsState>,
    settings_sm_state: State<'_, SettingsStateMachineState>,
    launch_config: State<'_, LaunchConfigState>,
) -> Result<(), String> {
    let mut guard = settings_state.settings.write().await;
    guard.rag_dominant_threshold = value;
    settings::save_settings(&guard).await?;

    // Refresh the SettingsStateMachine (Tier 1)
    let mut sm_guard = settings_sm_state.machine.write().await;
    sm_guard.refresh(&guard, &launch_config.tool_filter);

    println!("[Settings] rag_dominant_threshold updated to: {}", value);
    Ok(())
}

// ============ Always-On Configuration Commands ============

/// Update always-on built-in tools list
#[tauri::command]
pub async fn update_always_on_builtin_tools(
    tools: Vec<String>,
    settings_state: State<'_, SettingsState>,
    settings_sm_state: State<'_, SettingsStateMachineState>,
    launch_config: State<'_, LaunchConfigState>,
) -> Result<(), String> {
    let mut guard = settings_state.settings.write().await;
    guard.always_on_builtin_tools = tools.clone();
    settings::save_settings(&guard).await?;

    let mut sm_guard = settings_sm_state.machine.write().await;
    sm_guard.refresh(&guard, &launch_config.tool_filter);

    println!("[Settings] always_on_builtin_tools updated: {:?}", tools);
    Ok(())
}

/// Update always-on MCP tools list
#[tauri::command]
pub async fn update_always_on_mcp_tools(
    tools: Vec<String>,
    settings_state: State<'_, SettingsState>,
    settings_sm_state: State<'_, SettingsStateMachineState>,
    launch_config: State<'_, LaunchConfigState>,
) -> Result<(), String> {
    let mut guard = settings_state.settings.write().await;
    guard.always_on_mcp_tools = tools.clone();
    settings::save_settings(&guard).await?;

    let mut sm_guard = settings_sm_state.machine.write().await;
    sm_guard.refresh(&guard, &launch_config.tool_filter);

    println!("[Settings] always_on_mcp_tools updated: {:?}", tools);
    Ok(())
}

/// Update always-on database tables list
#[tauri::command]
pub async fn update_always_on_tables(
    tables: Vec<settings::AlwaysOnTableConfig>,
    settings_state: State<'_, SettingsState>,
    settings_sm_state: State<'_, SettingsStateMachineState>,
    launch_config: State<'_, LaunchConfigState>,
) -> Result<(), String> {
    let mut guard = settings_state.settings.write().await;
    guard.always_on_tables = tables.clone();
    settings::save_settings(&guard).await?;

    let mut sm_guard = settings_sm_state.machine.write().await;
    sm_guard.refresh(&guard, &launch_config.tool_filter);

    println!("[Settings] always_on_tables updated: {} tables", tables.len());
    Ok(())
}

/// Update always-on RAG paths list
#[tauri::command]
pub async fn update_always_on_rag_paths(
    paths: Vec<String>,
    settings_state: State<'_, SettingsState>,
    settings_sm_state: State<'_, SettingsStateMachineState>,
    launch_config: State<'_, LaunchConfigState>,
) -> Result<(), String> {
    let mut guard = settings_state.settings.write().await;
    guard.always_on_rag_paths = paths.clone();
    settings::save_settings(&guard).await?;

    let mut sm_guard = settings_sm_state.machine.write().await;
    sm_guard.refresh(&guard, &launch_config.tool_filter);

    println!("[Settings] always_on_rag_paths updated: {:?}", paths);
    Ok(())
}

/// Get a preview of all possible states for the settings UI
#[tauri::command]
pub async fn get_state_machine_preview(
    settings_state: State<'_, SettingsState>,
    settings_sm_state: State<'_, SettingsStateMachineState>,
) -> Result<Vec<StatePreview>, String> {
    let guard = settings_state.settings.read().await;

    // Use three-tier hierarchy: SettingsStateMachine provides capabilities
    let settings_sm_guard = settings_sm_state.machine.read().await;

    // Create a minimal PromptContext for preview
    let prompt_context = agentic_state::PromptContext {
        base_prompt: guard.system_prompt.clone(),
        has_attachments: false,
        attached_tables: Vec::new(),
        attached_tools: Vec::new(),
        attached_tabular_files: Vec::new(),
        tabular_column_info: Vec::new(),
        mcp_context: agentic_state::McpToolContext::default(),
        tool_call_format: guard.tool_call_formats.primary,
        model_tool_format: None,
        custom_tool_prompts: guard.tool_system_prompts.clone(),
        python_primary: guard.is_builtin_always_on("python_execution"),
    };

    let machine = AgenticStateMachine::new_from_settings_sm(&settings_sm_guard, prompt_context);

    let previews = machine.get_possible_states();
    println!(
        "[Settings] State machine preview: {} possible states (mode: {})",
        previews.len(),
        settings_sm_guard.operational_mode().name()
    );
    Ok(previews)
}

/// Update database toolbox configuration. Returns the databases that could not be read; an error means not saved.
#[tauri::command]
pub async fn update_database_toolbox_config(
    app_handle: tauri::AppHandle,
    config: settings::DatabaseToolboxConfig,
    settings_state: State<'_, SettingsState>,
    settings_sm_state: State<'_, SettingsStateMachineState>,
    launch_config: State<'_, LaunchConfigState>,
    handles: State<'_, ActorHandles>,
    embedding_state: State<'_, EmbeddingModelState>,
) -> Result<Vec<String>, String> {
    use crate::actors::database_toolbox_actor::DatabaseToolboxMsg;

    let mut guard = settings_state.settings.write().await;
    guard.database_toolbox = config.clone();
    settings::save_settings(&guard).await?;

    // Refresh the SettingsStateMachine (Tier 1)
    let mut sm_guard = settings_sm_state.machine.write().await;
    sm_guard.refresh(&guard, &launch_config.tool_filter);

    println!("[Settings] database_toolbox config updated");
    drop(guard);

    // If toolbox is disabled or has no enabled sources, ensure it's stopped
    if !config.enabled || config.sources.iter().all(|s| !s.enabled) {
        let (tx, rx) = oneshot::channel();
        let _ = handles
            .database_toolbox_tx
            .send(DatabaseToolboxMsg::Stop { reply_to: tx })
            .await;
        let _ = rx.await;
        println!("[Settings] database_toolbox stopped because it is disabled");
        return Ok(Vec::new());
    }

    // The settings are saved by now, so a database that cannot be read is reported and never undoes the save:
    // a source that was already broken would otherwise make every new one look as if it had failed.
    let problems = match refresh_database_schemas_for_config(&app_handle, &handles, &embedding_state, &config).await {
        Ok(summary) => summary.errors,
        Err(e) => vec![e],
    };
    if !problems.is_empty() {
        println!("[Settings] Saved; not every database could be read: {}", problems.join("; "));
    }
    Ok(problems)
}

/// Cancel the first-run download of GPU execution providers. The app stays usable on CPU models.
#[tauri::command]
pub fn cancel_ep_registration() {
    crate::actors::foundry::ep_registration_cancel_flag()
        .store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Get launch overrides from CLI
#[tauri::command]
pub async fn get_launch_overrides(
    launch_config: State<'_, LaunchConfigState>,
) -> Result<LaunchOverridesPayload, String> {
    // A direct-tool run calls the tool, not the model: it needs no table index, so it does not wait for one.
    if launch_config.launch_overrides.initial_prompt.is_some() && launch_config.launch_overrides.direct_tool.is_none() {
        // Give the launch-time schema index up to ten and a half minutes (it waits for the embedding
        // model, which starts after GPU provider registration) so the first prompt sees the tables.
        for _ in 0..2520 {
            if !launch_config
                .schema_index_pending
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    }
    Ok(LaunchOverridesPayload {
        model: launch_config.launch_overrides.model.clone(),
        initial_prompt: launch_config.launch_overrides.initial_prompt.clone(),
        queued_prompts: launch_config.launch_overrides.queued_prompts.clone(),
        same_chat: launch_config.launch_overrides.same_chat,
        direct_tool: launch_config.launch_overrides.direct_tool.clone(),
        developer_mode: launch_config.launch_overrides.developer_mode,
        theme: launch_config.launch_overrides.theme.clone(),
        open_settings: launch_config.launch_overrides.open_settings.clone(),
        select_tool: launch_config.launch_overrides.select_tool.clone(),
    })
}

/// Why the `--model` launch override was not applied at startup, if it wasn't.
/// The gateway records this before the model state becomes `Ready`.
#[tauri::command]
pub fn get_launch_model_problem(launch_config: State<'_, LaunchConfigState>) -> Option<String> {
    launch_config
        .launch_model_problem
        .read()
        .ok()
        .and_then(|guard| guard.clone())
}

/// Payload for launch overrides
#[derive(Clone, serde::Serialize)]
pub struct LaunchOverridesPayload {
    pub model: Option<String>,
    pub initial_prompt: Option<String>,
    pub queued_prompts: Vec<String>,
    pub same_chat: bool,
    pub direct_tool: Option<String>,
    pub open_settings: Option<String>,
    pub developer_mode: Option<bool>,
    pub theme: Option<String>,
    pub select_tool: Option<String>,
}

#[cfg(test)]
mod failed_enable_tests {
    use super::*;

    fn server(id: &str, enabled: bool) -> McpServerConfig {
        McpServerConfig { id: id.into(), name: id.into(), enabled, ..crate::settings::default_mcp_test_server() }
    }

    // rc18: update_mcp_server saved `enabled: true`, logged the failed start, and returned Ok, so the
    // server showed as on and stayed saved as on.
    #[test]
    fn a_server_that_failed_to_start_is_saved_as_off_and_the_error_is_returned() {
        let mut servers = vec![server("a", true), server("b", true)];
        let results = vec![("a".to_string(), Err("Could not start 'cargo': program not found".to_string())), ("b".to_string(), Ok(()))];
        let err = turn_off_if_start_failed(&mut servers, "a", &results).expect("failure reported");
        assert!(err.contains("program not found"), "{err}");
        assert!(!servers[0].enabled, "a failed start must not stay enabled");
        assert!(servers[1].enabled, "other servers are untouched");
    }

    #[test]
    fn a_failure_of_a_different_server_is_not_this_servers_error() {
        let mut servers = vec![server("a", true), server("b", true)];
        let results = vec![("b".to_string(), Err("boom".to_string()))];
        assert_eq!(turn_off_if_start_failed(&mut servers, "a", &results), None);
        assert!(servers[0].enabled && servers[1].enabled);
    }

    #[test]
    fn a_successful_start_changes_nothing() {
        let mut servers = vec![server("a", true)];
        assert_eq!(turn_off_if_start_failed(&mut servers, "a", &[("a".to_string(), Ok(()))]), None);
        assert!(servers[0].enabled);
    }
}
