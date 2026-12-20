//! Model Gateway Actor for Foundry Local integration.
//!
//! This module contains the main `ModelGatewayActor` which handles:
//! - Managing the Foundry Local service lifecycle
//! - Model loading, unloading, and pre-warming
//! - Chat completion streaming with cancellation support
//! - Embedding model management (CPU and GPU)
//! - Model state machine transitions

use crate::actors::startup_actor::StartupMsg;
use crate::is_verbose_logging_enabled;
use crate::process_utils::HideConsoleWindow;
use crate::protocol::{
    CachedModel, CatalogModel, FoundryMsg, FoundryServiceStatus, ModelFamily,
    ModelInfo, ModelState, ReasoningFormat, ResourceStatus, ToolFormat,
};
use crate::app_state::{GpuResourceGuard, LaunchConfigState, LoggingPersistence, SettingsState};
use crate::settings;
use crate::settings::ChatFormatName;
use fastembed::TextEmbedding;

// =============================================================================
// GPU EMBEDDING DISABLED - The following ort imports are commented out.
// To re-enable GPU embeddings, uncomment these imports and the corresponding
// code in ensure_gpu_embedding_model_loaded(), plus the ort dependencies in Cargo.toml.
// =============================================================================
// use fastembed::ExecutionProviderDispatch;
// #[cfg(target_os = "macos")]
// use ort::execution_providers::CoreMLExecutionProvider;
// #[cfg(not(target_os = "macos"))]
// use ort::execution_providers::{CUDAExecutionProvider, DirectMLExecutionProvider};
use serde_json::{json, Value};
use similar::{ChangeTag, TextDiff};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use tokio::process::Command;
use tokio::sync::{mpsc, RwLock};
use tokio::time::{sleep, timeout};

// Import from sibling modules in the foundry package
use super::request_builder::build_foundry_chat_request_body;
use super::backend::FoundryBackend; // brings trait methods into scope on SdkBackend
use super::service_manager::{
    find_foundry_binary, get_foundry_version, parse_foundry_service_status_output,
    FoundryModel, FoundryModelsResponse, ServiceStatus, DEFAULT_FALLBACK_MODEL, DEFAULT_MODEL,
};
use super::model_incompatibility::{find_cpu_variant_of_same_alias, friendly_incompatibility_reason};
use super::startup_model_selection::select_startup_model;
use super::stream_handler::{extract_text_from_stream_chunk, StreamingToolCalls};

/// Target embedding dimension (must match LanceDB schema)
const EMBEDDING_DIM: usize = 768;

/// Mirror the model state into the `PLUGABLE_CHAT_TEST_STATE` file. A load error is only
/// reported (the actor may still fall back to another model); an unreachable service is final.
fn record_model_state_for_tests(state: &ModelState) {
    use crate::test_state::{record, status, Phase};
    match state {
        ModelState::Ready { model_id } => record(Phase::Ready, status::OK, model_id),
        ModelState::ServiceUnavailable { message } => record(Phase::Error, status::FAILED, message),
        ModelState::Error { message, .. } => record(Phase::Error, "reported", message),
        _ => {}
    }
}

// StreamingToolCalls, build_foundry_chat_request_body, convert_chat_messages_to_foundry_format,
// extract_text_from_stream_chunk, find_foundry_binary, ServiceStatus, FoundryModel, FoundryModelsResponse,
// and DEFAULT_FALLBACK_MODEL are now imported from sibling modules.
// See: super::stream_handler, super::request_builder, super::service_manager

#[cfg(target_os="macos")]
mod mlx;

pub struct ModelGatewayActor {
    use_mlx: bool,
    foundry_msg_rx: mpsc::Receiver<FoundryMsg>,
    port: Option<u16>,
    model_id: Option<String>,
    /// Current state machine state for model management
    model_state: ModelState,
    available_models: Vec<String>,
    model_info: Vec<ModelInfo>,
    app_handle: AppHandle,
    /// GPU-accelerated embedding model for background RAG indexing
    shared_gpu_embedding_model: Arc<RwLock<Option<Arc<TextEmbedding>>>>,
    /// CPU-only embedding model for search during chat (avoids LLM eviction)
    shared_cpu_embedding_model: Arc<RwLock<Option<Arc<TextEmbedding>>>>,
    /// Execution Providers successfully registered by Foundry
    registered_eps: Vec<String>,
    /// All valid Execution Providers available on this system
    valid_eps: Vec<String>,
    /// Shared logging persistence (prompts, tools)
    logging_persistence: Arc<LoggingPersistence>,
    /// Shared HTTP client for all Foundry API requests (connection pooling)
    http_client: reqwest::Client,
    /// GPU resource guard for serializing GPU operations (prevents memory contention)
    gpu_guard: Arc<GpuResourceGuard>,
    /// Channel to report status to the startup coordinator
    startup_tx: Option<mpsc::Sender<StartupMsg>>,
    /// Detected Foundry Local version (e.g. "0.8.119"), lazily resolved.
    /// Used to key the incompatible-models blocklist so a runtime upgrade re-evaluates models.
    foundry_version: Option<String>,
    /// When `Some`, the foundry-local-sdk backend is active and all Foundry I/O is routed
    /// through it instead of the CLI + raw HTTP path. Selected via `AppSettings.foundry_backend`
    /// / the `PLUGABLE_FOUNDRY_BACKEND` env override.
    ///
    /// Held in an `Arc` so background tasks (model warm-up) can use it without borrowing `self`.
    sdk: Option<std::sync::Arc<super::backend::sdk::SdkBackend>>,
    /// Why the bundled runtime failed to load, kept so a later connection failure can report it.
    sdk_init_error: Option<String>,
}

impl ModelGatewayActor {
    pub fn new(
        foundry_msg_rx: mpsc::Receiver<FoundryMsg>,
        app_handle: AppHandle,
        shared_gpu_embedding_model: Arc<RwLock<Option<Arc<TextEmbedding>>>>,
        shared_cpu_embedding_model: Arc<RwLock<Option<Arc<TextEmbedding>>>>,
        logging_persistence: Arc<LoggingPersistence>,
        gpu_guard: Arc<GpuResourceGuard>,
        startup_tx: Option<mpsc::Sender<StartupMsg>>,
    ) -> Self {
        // Clone the handle for backend resolution (the original is moved into the struct).
        let app_handle_for_backend = app_handle.clone();

        // Create HTTP client with connection pooling optimized for local service
        let http_client = reqwest::Client::builder()
            .pool_idle_timeout(Duration::from_secs(90))
            .pool_max_idle_per_host(2)
            .tcp_keepalive(Duration::from_secs(60))
            .build()
            .expect("Failed to create HTTP client");

        #[cfg(target_os="macos")]
        let use_mlx = mlx::selected(&app_handle_for_backend);
        #[cfg(not(target_os="macos"))]
        let use_mlx = false;
        let (sdk, sdk_init_error) = if use_mlx {
            (None, None)
        } else {
            Self::resolve_sdk_backend(&app_handle_for_backend)
        };

        Self {
            use_mlx,
            foundry_msg_rx,
            port: None,
            model_id: None,
            model_state: ModelState::Initializing,
            available_models: Vec::new(),
            model_info: Vec::new(),
            app_handle,
            shared_gpu_embedding_model,
            shared_cpu_embedding_model,
            registered_eps: Vec::new(),
            valid_eps: Vec::new(),
            logging_persistence,
            http_client,
            gpu_guard,
            startup_tx,
            foundry_version: None,
            sdk,
            sdk_init_error,
        }
    }

    /// Resolve the configured backend. Returns `Some(SdkBackend)` when the SDK backend is
    /// selected (env `PLUGABLE_FOUNDRY_BACKEND` overrides `AppSettings.foundry_backend`),
    /// reusing the existing `~/.foundry/cache`. Falls back to `None` (CLI/HTTP) on any error.
    fn resolve_sdk_backend(
        app_handle: &AppHandle,
    ) -> (Option<std::sync::Arc<super::backend::sdk::SdkBackend>>, Option<String>) {
        let setting = app_handle
            .try_state::<SettingsState>()
            .map(|s| futures::executor::block_on(s.settings.read()).foundry_backend)
            .unwrap_or_default();
        let cli_installed = {
            let p = super::service_manager::find_foundry_binary();
            std::path::Path::new(&p).exists()
        };
        let (kind, cli_notice) = crate::settings::FoundryBackendKind::resolve(setting).effective(cli_installed);
        if let Some(n) = cli_notice {
            println!("[FoundryActor] {n}");
            crate::app_log::log("foundry", n);
        }
        match kind {
            crate::settings::FoundryBackendKind::CliHttp => {
                println!("[FoundryActor] Backend: CLI + HTTP (legacy)");
                (None, None)
            }
            crate::settings::FoundryBackendKind::Sdk => {
                let cache = match dirs::home_dir() {
                    Some(h) => h.join(".foundry").join("cache"),
                    None => {
                        println!("[FoundryActor] SDK backend: no home dir; falling back to CLI");
                        return (None, Some("Could not find your home folder".to_string()));
                    }
                };
                // In packaged builds, point the SDK loader at the bundled native libs;
                // `None` in dev lets the SDK use its compile-time OUT_DIR.
                // `PLUGABLE_FOUNDRY_LIBRARY_DIR` forces the lookup (even to an empty folder) so the
                // "runtime missing" failure can be reproduced on any machine; see docs/clean-host-testing.md.
                let library_dir = match std::env::var_os("PLUGABLE_FOUNDRY_LIBRARY_DIR") {
                    Some(d) => Some(PathBuf::from(d)),
                    None => Self::foundry_library_dir(app_handle),
                };
                match super::backend::sdk::SdkBackend::new(&cache, library_dir.as_deref()) {
                    Ok(b) => {
                        let b = std::sync::Arc::new(b);
                        super::gpu_registration::remember_sdk(&b);
                        match &library_dir {
                            Some(d) => {
                                crate::preflight::set_engine_dir(d);
                                crate::app_log::log(
                                    "gpu",
                                    &format!("engine: foundry-local {} (bundled runtime @ {})", super::backend::sdk::FOUNDRY_SDK_VERSION_KEY, d.display()),
                                );
                            }
                            None => println!(
                                "[FoundryActor] Backend: foundry-local {} (dev runtime from OUT_DIR)",
                                super::backend::sdk::FOUNDRY_SDK_VERSION_KEY
                            ),
                        }
                        (Some(b), None)
                    }
                    Err(e) => {
                        println!("[FoundryActor] SDK backend init failed ({e}); falling back to CLI");
                        (None, Some(e.to_string()))
                    }
                }
            }
        }
    }

    /// Locate the bundled `foundry-local-sdk` native runtime libraries inside the packaged
    /// app. Returns the directory containing `Microsoft.AI.Foundry.Local.Core.<ext>` (its
    /// onnxruntime siblings live alongside it), or `None` in dev — where the SDK loads from
    /// its compile-time OUT_DIR instead.
    ///
    /// Probes the candidate locations the per-platform Tauri config bundles into:
    ///   - Windows/Linux: the Tauri resource dir's `foundry-libs/` subdir (and the resource
    ///     dir itself / next to the executable as fallbacks).
    ///   - macOS: `Contents/Frameworks` (reached from the resource or executable dir).
    /// The first directory that actually contains the core library wins, so this stays
    /// correct regardless of which bundling mechanism placed the files.
    fn foundry_library_dir(app_handle: &AppHandle) -> Option<PathBuf> {
        let core_lib = if cfg!(target_os = "windows") {
            "Microsoft.AI.Foundry.Local.Core.dll"
        } else if cfg!(target_os = "macos") {
            "Microsoft.AI.Foundry.Local.Core.dylib"
        } else {
            "Microsoft.AI.Foundry.Local.Core.so"
        };

        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(res) = app_handle.path().resource_dir() {
            candidates.push(res.join("foundry-libs"));
            candidates.push(res.clone());
            // macOS bundle layout: .../Contents/Resources -> .../Contents/Frameworks
            if let Some(contents) = res.parent() {
                candidates.push(contents.join("Frameworks"));
            }
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                candidates.push(dir.to_path_buf());
                // macOS: .../Contents/MacOS -> .../Contents/Frameworks
                if let Some(contents) = dir.parent() {
                    candidates.push(contents.join("Frameworks"));
                }
            }
        }

        candidates.into_iter().find(|d| d.join(core_lib).exists())
    }

    fn model_supports_responses(model_id: &str) -> bool {
        let lower = model_id.to_lowercase();
        // Heuristic: gpt-oss models expose /v1/responses in Foundry Local (see model card)
        lower.contains("gpt-oss")
    }

    // ============ Incompatible-model blocklist ============
    // Some models can't be loaded by the installed Foundry Local runtime (e.g. an
    // architecture the bundled onnxruntime-genai doesn't support yet). Loading them
    // returns a deterministic 5xx. Rather than letting the user hit a raw error and
    // having their selection silently overwritten, we learn from the failure: record
    // the model (keyed by Foundry version) and never offer it again on this version.
    // Because the key is the version, a Foundry upgrade re-evaluates the model.

    /// Detected Foundry version, using the cached value when available and otherwise
    /// detecting on demand. Returns "unknown" if it can't be determined (still a valid
    /// blocklist key — a later successful detection simply prunes the "unknown" entries).
    fn current_foundry_version(&self) -> String {
        // SDK backend: key the blocklist on the SDK runtime (e.g. "sdk-1.2.0") rather than
        // the CLI's `foundry --version`. Distinct key spaces mean a model blocklisted on the
        // old CLI runtime is automatically re-evaluated under the SDK runtime.
        if let Some(sdk) = &self.sdk {
            return sdk.runtime_version_key();
        }
        self.foundry_version
            .clone()
            .or_else(get_foundry_version)
            .unwrap_or_else(|| "unknown".to_string())
    }

    /// True if `model_id` is recorded as incompatible with the current Foundry version.
    fn is_model_incompatible(&self, model_id: &str) -> bool {
        if self.sdk.is_some() && super::backend::sdk::blocked_variant(model_id) {
            return true;
        }
        let version = self.current_foundry_version();
        if let Some(settings_state) = self.app_handle.try_state::<SettingsState>() {
            let guard = futures::executor::block_on(settings_state.settings.read());
            return guard.incompatible_models.get(model_id) == Some(&version);
        }
        false
    }

    /// The stored human-readable reason `model_id` was blocklisted, if it is blocklisted now.
    fn incompatible_reason_for(&self, model_id: &str) -> Option<String> {
        if self.sdk.is_some() && super::backend::sdk::blocked_variant(model_id) {
            return Some(super::backend::sdk::MAC_GPU_REMEDY.into());
        }
        if !self.is_model_incompatible(model_id) {
            return None;
        }
        let settings_state = self.app_handle.try_state::<SettingsState>()?;
        let guard = futures::executor::block_on(settings_state.settings.read());
        guard.incompatible_model_reasons.get(model_id).cloned()
    }

    /// Record `model_id` as incompatible with the current Foundry version and persist it.
    async fn mark_model_incompatible(&self, model_id: &str, reason: &str) {
        let version = self.current_foundry_version();
        if let Some(settings_state) = self.app_handle.try_state::<SettingsState>() {
            let mut guard = settings_state.settings.write().await;
            if guard.incompatible_models.get(model_id) == Some(&version) {
                return; // already recorded for this version
            }
            guard
                .incompatible_models
                .insert(model_id.to_string(), version.clone());
            guard.incompatible_model_reasons.insert(
                model_id.to_string(),
                friendly_incompatibility_reason(reason, &version),
            );
            println!(
                "[FoundryActor] 🚫 Marked '{}' incompatible with Foundry {} ({})",
                model_id, version, reason
            );
            if let Err(e) = settings::save_settings(&guard).await {
                println!(
                    "[FoundryActor] ❌ Failed to persist incompatible model '{}': {}",
                    model_id, e
                );
            }
        }
    }

    /// Detect the Foundry version once per session, cache it on the actor, and drop any
    /// blocklist entries recorded under a *different* version — so an upgrade gives every
    /// model a fresh chance. Cheap no-op after the first call (the subprocess runs once).
    async fn ensure_foundry_version_and_prune_blocklist(&mut self) {
        if self.foundry_version.is_some() {
            return;
        }
        // SDK backend uses its build-pinned runtime key; CLI uses `foundry --version`.
        let version = if let Some(sdk) = &self.sdk {
            sdk.runtime_version_key()
        } else {
            get_foundry_version().unwrap_or_else(|| "unknown".to_string())
        };
        self.foundry_version = Some(version.clone());
        if let Some(settings_state) = self.app_handle.try_state::<SettingsState>() {
            let mut guard = settings_state.settings.write().await;
            let before = guard.incompatible_models.len();
            guard
                .incompatible_models
                .retain(|_, v| *v == version);
            let still_blocked: Vec<String> = guard.incompatible_models.keys().cloned().collect();
            guard
                .incompatible_model_reasons
                .retain(|model_id, _| still_blocked.contains(model_id));
            let pruned = before - guard.incompatible_models.len();
            if pruned > 0 {
                println!(
                    "[FoundryActor] Foundry version is {} — pruned {} stale incompatible-model entry(ies)",
                    version, pruned
                );
                if let Err(e) = settings::save_settings(&guard).await {
                    println!("[FoundryActor] ❌ Failed to persist pruned blocklist: {}", e);
                }
            }
        }
    }

    /// Check if Foundry reports GPU execution providers are available
    #[allow(dead_code)] // May be useful for future GPU detection logic
    fn has_gpu_eps(valid_eps: &[String]) -> bool {
        for ep in valid_eps {
            let ep_lower = ep.to_lowercase();
            if ep_lower.contains("cuda")
                || ep_lower.contains("tensorrt")
                || ep_lower.contains("coreml")
                || ep_lower.contains("openvino")
                || ep_lower.contains("directml")
                || ep_lower.contains("rocm")
            {
                return true;
            }
        }
        false
    }

    /// Pre-warm the HTTP connection pool by making a lightweight request to Foundry.
    /// This ensures the first chat completion doesn't pay the connection establishment cost.
    async fn prewarm_http_connection(&self) {
        // The SDK backend runs in-process; there is no REST connection to warm.
        if self.sdk.is_some() {
            return;
        }
        if let Some(port) = self.port {
            let url = format!("http://127.0.0.1:{}/openai/status", port);
            println!("FoundryActor: Pre-warming HTTP connection to {}", url);
            let start = std::time::Instant::now();
            match self
                .http_client
                .get(&url)
                .timeout(Duration::from_secs(5))
                .send()
                .await
            {
                Ok(_) => {
                    println!(
                        "FoundryActor: HTTP connection pre-warmed in {:?}",
                        start.elapsed()
                    );
                }
                Err(e) => {
                    println!(
                        "FoundryActor: ⚠️ Failed to pre-warm connection (non-fatal): {:?}",
                        e
                    );
                    println!(
                        "FoundryActor: Pre-warm connection error details - url: {}, is_timeout: {}, is_connect: {}",
                        url, e.is_timeout(), e.is_connect()
                    );
                }
            }
        }
    }

    /// SDK-backend warm-up: load the model in-process with `model.load()`.
    ///
    /// The Foundry CLI's service serves `GET /openai/load/{name}`, but the web service the
    /// SDK hosts answers 404 for it, so warming through REST never loaded anything and left
    /// the GPU idle. Microsoft's SDK reference loads with `model.load()`. Unlike the REST
    /// path this reports a failure to the UI instead of only logging it.
    fn prewarm_model_via_sdk(
        &self,
        sdk: std::sync::Arc<super::backend::sdk::SdkBackend>,
        model_name: String,
    ) {
        let app_handle = self.app_handle.clone();
        let gpu_guard = self.gpu_guard.clone();

        tokio::spawn(async move {
            // Same GPU mutex as the REST path: no load while embeddings use the GPU.
            let _gpu_lock = gpu_guard.mutex.lock().await;
            *gpu_guard.current_operation.write().await =
                Some(format!("Pre-warming LLM: {}", model_name));

            let _ = app_handle.emit(
                "gpu-status",
                json!({ "operation": "prewarm", "model": &model_name, "status": "started" }),
            );
            let _ = app_handle.emit(
                "chat-stream-status",
                json!({
                    "phase": "prewarming",
                    "message": format!("Loading {} into memory...", model_name)
                }),
            );
            println!(
                "FoundryActor: 🔥 Pre-warming model {} via the SDK (loading into memory)...",
                model_name
            );
            let start = std::time::Instant::now();

            // A first load of a multi-GB model can be slow; allow five minutes.
            let outcome =
                tokio::time::timeout(Duration::from_secs(300), sdk.load(&model_name)).await;
            match outcome {
                Ok(Ok(())) => {
                    println!(
                        "FoundryActor: ✅ Model {} pre-warmed in {:?}",
                        model_name,
                        start.elapsed()
                    );
                    let _ = app_handle.emit(
                        "chat-stream-status",
                        json!({ "phase": "prewarm_complete", "message": format!("{} ready", model_name) }),
                    );
                }
                Ok(Err(e)) => {
                    println!(
                        "FoundryActor: ⚠️ Model pre-warm failed (the first chat will retry): {} - {:?}",
                        model_name, e
                    );
                    let _ = app_handle.emit(
                        "chat-stream-status",
                        json!({
                            "phase": "prewarm_failed",
                            "message": format!("Could not load {} ahead of time; it will load on first use.", model_name)
                        }),
                    );
                }
                Err(_) => {
                    println!(
                        "FoundryActor: ⚠️ Model pre-warm timed out after 300s: {}",
                        model_name
                    );
                    let _ = app_handle.emit(
                        "chat-stream-status",
                        json!({
                            "phase": "prewarm_failed",
                            "message": format!("Loading {} is taking longer than expected.", model_name)
                        }),
                    );
                }
            }

            *gpu_guard.current_operation.write().await = None;
            let _ = app_handle.emit(
                "gpu-status",
                json!({ "operation": "prewarm", "model": &model_name, "status": "completed" }),
            );
        });
    }

    /// Pre-load a model into VRAM to reduce time-to-first-token.
    /// This is fire-and-forget - we don't wait for completion.
    /// The model load happens in the background and will be ready for the first chat.
    /// 
    /// IMPORTANT: Acquires GPU mutex to prevent contention with embedding operations.
    fn prewarm_model_in_background(&self, model_name: String) {
        if let Some(sdk) = self.sdk.clone() {
            self.prewarm_model_via_sdk(sdk, model_name);
            return;
        }
        if let Some(port) = self.port {
            let client = self.http_client.clone();
            let app_handle = self.app_handle.clone();
            let gpu_guard = self.gpu_guard.clone();
            
            // Spawn a background task to load the model
            tokio::spawn(async move {
                // Acquire GPU mutex to prevent contention with embedding operations
                let _gpu_lock = gpu_guard.mutex.lock().await;
                *gpu_guard.current_operation.write().await = Some(format!("Pre-warming LLM: {}", model_name));
                
                // Emit GPU status event
                let _ = app_handle.emit("gpu-status", json!({
                    "operation": "prewarm",
                    "model": &model_name,
                    "status": "started"
                }));
                
                let encoded_name = urlencoding::encode(&model_name);
                let url = format!(
                    "http://127.0.0.1:{}/openai/load/{}?ttl=0",
                    port, encoded_name
                );
                println!(
                    "FoundryActor: 🔥 Pre-warming model {} (loading into VRAM)...",
                    model_name
                );
                let start = std::time::Instant::now();
                
                // Emit status so UI knows what's happening
                let _ = app_handle.emit(
                    "chat-stream-status",
                    serde_json::json!({
                        "phase": "prewarming",
                        "message": format!("Loading {} into memory...", model_name)
                    }),
                );
                
                match client
                    .get(&url)
                    .timeout(Duration::from_secs(120)) // 2 minute timeout for loading
                    .send()
                    .await
                {
                    Ok(resp) if resp.status().is_success() => {
                        let elapsed = start.elapsed();
                        println!(
                            "FoundryActor: ✅ Model {} pre-warmed in {:?}",
                            model_name,
                            elapsed
                        );
                        // Clear the loading status in UI
                        let _ = app_handle.emit(
                            "chat-stream-status",
                            serde_json::json!({
                                "phase": "prewarm_complete",
                                "message": format!("{} ready", model_name)
                            }),
                        );
                    }
                    Ok(resp) => {
                        let status = resp.status();
                        let body = resp.text().await.unwrap_or_default();
                        println!(
                            "FoundryActor: ⚠️ Model pre-warm returned status {} for {}: {}",
                            status, model_name, body
                        );
                        println!(
                            "FoundryActor: Pre-warm request URL was: {}",
                            url
                        );
                    }
                    Err(e) => {
                        // This is non-fatal - the model will be loaded on first use
                        println!(
                            "FoundryActor: ⚠️ Model pre-warm failed (non-fatal): {} - {:?}",
                            model_name, e
                        );
                        println!(
                            "FoundryActor: Pre-warm error details - kind: {:?}, url: {}, is_timeout: {}, is_connect: {}",
                            e.status(), url, e.is_timeout(), e.is_connect()
                        );
                    }
                }
                
                // Clear GPU operation status and emit completion
                *gpu_guard.current_operation.write().await = None;
                let _ = app_handle.emit("gpu-status", json!({
                    "operation": "prewarm",
                    "model": &model_name,
                    "status": "completed"
                }));
            });
        }
    }

    // ============ Model State Machine Methods ============

    /// Transition to a new model state and emit event to frontend
    fn transition_model_state(&mut self, new_state: ModelState) {
        use std::io::Write;
        let old_state = std::mem::replace(&mut self.model_state, new_state.clone());
        
        println!(
            "[ModelStateMachine] Transition: {:?} -> {:?}",
            old_state, new_state
        );
        let _ = std::io::stdout().flush();
        
        self.emit_model_state_changed();
    }

    /// Emit the current model state to the frontend
    fn emit_model_state_changed(&self) {
        use std::time::{SystemTime, UNIX_EPOCH};
        
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        
        let event_payload = serde_json::json!({
            "state": &self.model_state,
            "timestamp": timestamp
        });
        
        if let Err(e) = self.app_handle.emit("model-state-changed", event_payload) {
            eprintln!("[ModelStateMachine] Failed to emit state change: {:?}", e);
        }
        record_model_state_for_tests(&self.model_state);
        
        // Also report to startup coordinator
        self.report_to_startup_coordinator();
    }

    /// Report current status to the startup coordinator
    fn report_to_startup_coordinator(&self) {
        if let Some(tx) = &self.startup_tx {
            let foundry_status = if self.port.is_some() || (self.use_mlx && matches!(self.model_state,ModelState::Ready{..})) {
                ResourceStatus::Ready
            } else {
                ResourceStatus::Initializing
            };

            let msg = StartupMsg::ReportFoundryStatus {
                status: foundry_status,
                model_state: Some(self.model_state.clone()),
                available_models: Some(self.available_models.clone()),
                model_info: Some(self.model_info.clone()),
                current_model: self.model_id.clone(),
            };

            if let Err(e) = tx.try_send(msg) {
                eprintln!("[FoundryActor] Failed to report to startup coordinator: {:?}", e);
            }
        }
    }

    /// Transition to Ready state with the given model
    fn transition_to_ready(&mut self, model_id: String) {
        // Also update the legacy model_id field for compatibility
        self.model_id = Some(model_id.clone());
        self.transition_model_state(ModelState::Ready { model_id });
    }

    /// Transition to Error state
    fn transition_to_error(&mut self, message: String, last_model: Option<String>) {
        self.transition_model_state(ModelState::Error { message, last_model });
    }

    /// Build the user-facing text for a catastrophic startup failure, logging it for support.
    fn describe_startup_failure(&self, failure: &crate::startup_failure::StartupFailure) -> String {
        let log_dir = crate::paths::get_config_dir().display().to_string();
        // Probing runs `nvidia-smi`/`reg` once; this path only runs when startup has already failed.
        let diagnostics = crate::gpu_diagnostics::snapshot_blocking();
        let msg = crate::startup_failure::describe_with_diagnostics(
            failure,
            crate::startup_failure::Os::current(),
            &log_dir,
            &diagnostics,
        );
        println!("[FoundryActor] Startup failure: {failure:?}");
        msg
    }

    /// Transition to ServiceUnavailable state
    fn transition_to_service_unavailable(&mut self, message: String) {
        self.transition_model_state(ModelState::ServiceUnavailable { message });
    }

    /// Transition to ServiceRestarting state
    fn transition_to_service_restarting(&mut self) {
        self.transition_model_state(ModelState::ServiceRestarting);
    }

    /// Transition to Reconnecting state
    fn transition_to_reconnecting(&mut self) {
        self.transition_model_state(ModelState::Reconnecting);
    }

    /// Lazily load the GPU embedding model on demand for RAG indexing.
    /// 
    /// NOTE: GPU EMBEDDING DISABLED - This function now always returns an error.
    /// The callers (rag.rs, database.rs) will fall back to CPU embedding.
    /// 
    /// To re-enable GPU embeddings:
    /// 1. Uncomment the ort dependencies in Cargo.toml
    /// 2. Uncomment the ort imports at the top of this file
    /// 3. Restore this function's original implementation (see git history or comments below)
    #[allow(dead_code)]
    async fn ensure_gpu_embedding_model_loaded(&self) -> Result<Arc<TextEmbedding>, String> {
        // GPU embedding is disabled - always return error to trigger CPU fallback
        println!("FoundryActor: GPU embedding is disabled, falling back to CPU");
        Err("GPU embedding is disabled (ONNX dependency removed). Using CPU embedding.".to_string())
        
        // =========================================================================
        // ORIGINAL GPU EMBEDDING CODE - Uncomment to restore GPU embedding support
        // =========================================================================
        // 
        // // NOTE: We intentionally do NOT cache the GPU embedding model.
        // // Previously, caching caused hangs because:
        // // 1. GPU model was loaded and cached
        // // 2. LLM prewarm evicted the embedding model's GPU resources  
        // // 3. Calling embed() on the stale cached model hung indefinitely
        // // By always loading fresh, we ensure GPU resources are properly allocated.
        //
        // // Need to load the model
        // println!("╔══════════════════════════════════════════════════════════════╗");
        // println!("║  LOADING GPU EMBEDDING MODEL (on-demand for RAG)            ║");
        // println!("╚══════════════════════════════════════════════════════════════╝");
        //
        // let start = std::time::Instant::now();
        // 
        // // Emit progress event
        // let _ = self.app_handle.emit("embedding-init-progress", serde_json::json!({
        //     "message": "Loading GPU embedding model for RAG indexing...",
        //     "is_complete": false
        // }));
        //
        // // Build GPU execution providers
        // // Use catch_unwind to handle panics from ORT initialization (e.g., missing DLLs on Windows)
        // // Also suppress the crash dialog since we handle failures gracefully
        // let gpu_result = tokio::task::spawn_blocking(move || {
        //     // Suppress crash dialog for ORT initialization - this is optional and we handle failures gracefully
        //     let _guard = SuppressCrashDialogGuard::new();
        //     
        //     std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        //         let mut options = InitOptions::new(EmbeddingModel::BGEBaseENV15);
        //         options.show_download_progress = true;
        //         
        //         let mut eps: Vec<ExecutionProviderDispatch> = Vec::new();
        //         
        //         // On macOS, use CoreML (Metal GPU acceleration)
        //         #[cfg(target_os = "macos")]
        //         {
        //             eps.push(CoreMLExecutionProvider::default().into());
        //             println!("FoundryActor: GPU embedding model using CoreML (Metal)");
        //         }
        //         
        //         // On Windows/Linux, try CUDA and DirectML
        //         #[cfg(not(target_os = "macos"))]
        //         {
        //             // Try CUDA first, then DirectML
        //             eps.push(CUDAExecutionProvider::default().into());
        //             eps.push(DirectMLExecutionProvider::default().into());
        //             println!("FoundryActor: GPU embedding model trying CUDA/DirectML");
        //         }
        //         
        //         if !eps.is_empty() {
        //             options.execution_providers = eps;
        //         }
        //
        //         TextEmbedding::try_new(options)
        //     }))
        // })
        // .await
        // .map_err(|e| format!("GPU embedding model init task panicked: {}", e))?;
        //
        // // Handle panic from catch_unwind
        // let gpu_result = match gpu_result {
        //     Ok(inner_result) => inner_result,
        //     Err(panic_payload) => {
        //         let panic_msg = if let Some(s) = panic_payload.downcast_ref::<&str>() {
        //             s.to_string()
        //         } else if let Some(s) = panic_payload.downcast_ref::<String>() {
        //             s.clone()
        //         } else {
        //             "Unknown panic".to_string()
        //         };
        //         return Err(format!("ONNX Runtime panic (missing DLL?): {}", panic_msg));
        //     }
        // };
        // 
        // let gpu_result = gpu_result
        //     .map_err(|e| format!("Failed to load GPU embedding model: {}", e))?;
        //
        // let elapsed = start.elapsed();
        // println!(
        //     "FoundryActor: GPU embedding model loaded in {:.2}s",
        //     elapsed.as_secs_f64()
        // );
        //
        // // NOTE: We intentionally do NOT cache the model to avoid stale GPU state issues.
        // // Each RAG indexing operation gets a fresh model with properly allocated GPU resources.
        // let model = Arc::new(gpu_result);
        //
        // // Emit completion
        // let _ = self.app_handle.emit("embedding-init-progress", serde_json::json!({
        //     "message": "GPU embedding model loaded",
        //     "is_complete": true
        // }));
        //
        // Ok(model)
    }

    /// Register GPU execution providers before the catalog is read (SDK backend only).
    ///
    /// Without this the app runs with only `CPUExecutionProvider` ("EP registration deferred"
    /// in Foundry's log), the catalog offers only CPU variants and GPU models cannot load.
    /// First run downloads about 1.5 GB; the UI shows progress and `cancel_ep_registration`
    /// stops it. Failure or cancellation never blocks start-up: CPU models still work.
    async fn register_gpu_execution_providers(&self) {
        let Some(sdk) = self.sdk.clone() else {
            crate::test_state::record(
                crate::test_state::Phase::EpRegistration,
                crate::test_state::status::SKIPPED,
                "SDK backend not in use",
            );
            super::gpu_registration::mark_startup_registration_done();
            return;
        };
        if crate::engine_health::gpu_off() {
            crate::test_state::record(
                crate::test_state::Phase::EpRegistration,
                crate::test_state::status::SKIPPED,
                "GPU acceleration is switched off (the app closed unexpectedly twice in a row)",
            );
            crate::app_log::log("gpu", "GPU provider registration skipped: GPU acceleration is switched off");
            super::gpu_registration::mark_startup_registration_done();
            return;
        }
        // Provider download and registration run native code and the network; a hang here used to
        // block start-up for good. Bound it, then carry on with what is registered.
        let limit = std::env::var("PLUGABLE_CHAT_EP_REGISTER_TIMEOUT_SECS").ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or(crate::actors::startup_actor::EP_REGISTRATION_LIMIT_SECS);
        let attempt = async {
            if crate::engine_health::test_fault("registration-hang") {
                std::future::pending::<()>().await;
            }
            super::gpu_registration::run_registration(&sdk, &self.app_handle, 1).await
        };
        let summary = match tokio::time::timeout(Duration::from_secs(limit), attempt).await {
            Ok(s) => s,
            Err(_) => {
                super::ep_registration_cancel_flag().store(true, std::sync::atomic::Ordering::SeqCst);
                crate::preflight::set_registering(false);
                crate::app_log::log("gpu", &format!("GPU provider registration gave up after {limit}s; continuing on what is registered"));
                super::gpu_registration::mark_startup_registration_done();
                return;
            }
        };
        super::gpu_registration::mark_startup_registration_done();
        // A failed first run used to leave the app on CPU models until restart. Transient
        // causes (network) are retried in the background with backoff; permanent ones
        // (driver, missing library) wait for the user, who gets a Retry button.
        if super::gpu_registration::should_retry(&summary) {
            super::gpu_registration::spawn_retry(self.app_handle.clone());
        }
    }

    pub async fn run(mut self) {
        println!("Initializing local model gateway...");
        
        // Emit initial Initializing state
        self.emit_model_state_changed();

        // Try to start the service or ensure it's running
        if !self.use_mlx {
            if let Err(e) = self.ensure_service_running().await {
                println!(
                    "Warning: Failed to ensure Foundry service is running: {}",
                    e
                );
                let failure = match &self.sdk_init_error {
                    Some(sdk_err) => crate::startup_failure::StartupFailure::RuntimeLoadFailed {
                        error: format!("{sdk_err}; fallback also failed: {e}"),
                    },
                    None => crate::startup_failure::StartupFailure::ServiceStartFailed { error: e.to_string() },
                };
                let msg = self.describe_startup_failure(&failure);
                self.transition_to_service_unavailable(msg);
            }

            // What Windows says is installed, independent of the engine, so a later "no GPU" can be
            // explained. Runs beside start-up; the report lands in the logs folder.
            tokio::task::spawn_blocking(crate::preflight::build_report_blocking);
        }
        // Initialize CPU embedding model at startup for search during chat. It starts here, in
        // parallel with GPU provider registration (which can take 15 minutes on a first run),
        // because the two use different network hosts and neither needs the other. It used to
        // wait for registration, so a slow GPU setup delayed search for no reason.
        // GPU embedding model is loaded on-demand when RAG indexing is requested,
        // to avoid GPU memory contention with the LLM at startup.
        println!("FoundryActor: Initializing CPU embedding model (BGE-Base-EN-v1.5) in parallel with GPU setup...");
        {
            let shared_cpu_model = Arc::clone(&self.shared_cpu_embedding_model);
            let app_handle_clone = self.app_handle.clone();
            // Separate task so the actor message loop is never blocked.
            tokio::spawn(async move {
                super::embedding_init::run_embedding_init_with_recovery(app_handle_clone, shared_cpu_model).await;
            });
        }

        #[cfg(target_os="macos")]
        let mut worker = None;
        if self.use_mlx {
            #[cfg(target_os="macos")]
            let _ = self.start_mlx(&mut worker).await;
        } else {
            // GPU providers must be registered before the catalog and model selection are read.
            self.register_gpu_execution_providers().await;

            // Try to get the port and EPs with retries
            // Foundry may take time to start up, so we retry with exponential backoff
            // 8 retries × 1.5x backoff (2s initial, 10s max) = ~45 seconds max wait
            let connected = self.update_connection_info_with_retry(8, Duration::from_secs(2))
                .await;

            // If connection failed and we're still in Initializing, transition to ServiceUnavailable
            if !connected && matches!(self.model_state, ModelState::Initializing) {
                let failure = crate::startup_failure::StartupFailure::NotConnected {
                    runtime_error: self.sdk_init_error.clone(),
                };
                let msg = self.describe_startup_failure(&failure);
                self.transition_to_service_unavailable(msg);
            }

            // The catalog has been read: report both views of the GPU now that the engine has answered.
            tokio::task::spawn_blocking(crate::preflight::build_report_blocking);
            super::gpu_registration::spawn_hardware_watcher(self.app_handle.clone());

            // Pre-warm the HTTP connection pool so first chat request doesn't pay connection cost
            self.prewarm_http_connection().await;

            // Pre-warm the SELECTED model (from settings or fallback), NOT the first model!
            // The model_id is set by update_connection_info() which respects settings.
            if let Some(selected_model) = self.model_id.clone() {
                println!("FoundryActor: Pre-warming selected model: {}", selected_model);
                self.prewarm_model_in_background(selected_model);
            } else {
                println!("FoundryActor: No model selected yet, skipping pre-warm");
            }
        }

        while let Some(msg) = self.foundry_msg_rx.recv().await {
            #[cfg(target_os="macos")]
            if self.use_mlx && !matches!(&msg, FoundryMsg::GetEmbedding{..} | FoundryMsg::GetGpuEmbeddingModel{..} | FoundryMsg::GetCachedModels{..} | FoundryMsg::GetCurrentModel{..} | FoundryMsg::GetModelState{..}) {
                self.mlx_message(msg,&mut worker).await;
                continue;
            }
            match msg {
                FoundryMsg::GetEmbedding { text, use_gpu, respond_to } => {
                    // Select the appropriate model based on use_gpu flag:
                    // - GPU model: For RAG indexing (background, can evict LLM)
                    // - CPU model: For search during chat (avoids LLM eviction)
                    let model_type = if use_gpu { "GPU" } else { "CPU" };
                    
                    // For GPU embeddings, acquire the GPU mutex to prevent contention
                    let _gpu_lock = if use_gpu {
                        *self.gpu_guard.current_operation.write().await = Some("GPU embedding inference".to_string());
                        Some(self.gpu_guard.mutex.lock().await)
                    } else {
                        None
                    };
                    
                    let model_guard = if use_gpu {
                        self.shared_gpu_embedding_model.read().await
                    } else {
                        self.shared_cpu_embedding_model.read().await
                    };
                    
                    if let Some(model) = model_guard.as_ref() {
                        let model_clone = Arc::clone(model);
                        let text_clone = text.clone();
                        drop(model_guard); // Release lock before blocking operation

                        println!(
                            "FoundryActor: Generating {} embedding (text len: {})",
                            model_type, text.len()
                        );
                        
                        let embed_start = std::time::Instant::now();

                        match tokio::task::spawn_blocking(move || {
                            model_clone.embed(vec![text_clone], None)
                        })
                        .await
                        {
                            Ok(Ok(embeddings)) => {
                                let embed_elapsed = embed_start.elapsed();
                                if let Some(embedding) = embeddings.into_iter().next() {
                                    println!(
                                        "FoundryActor: Generated {} embedding (dim: {}) in {:?}",
                                        model_type, embedding.len(), embed_elapsed
                                    );
                                    let _ = respond_to.send(embedding);
                                } else {
                                    println!("FoundryActor ERROR: Empty {} embedding result, using fallback", model_type);
                                    let _ = respond_to.send(vec![0.0; EMBEDDING_DIM]);
                                }
                            }
                            Ok(Err(e)) => {
                                println!("FoundryActor ERROR: ❌ {} embedding generation failed: {:?}", model_type, e);
                                println!("FoundryActor: Embedding error details - text_len: {}, model_type: {}", text.len(), model_type);
                                let _ = respond_to.send(vec![0.0; EMBEDDING_DIM]);
                            }
                            Err(e) => {
                                println!("FoundryActor ERROR: ❌ {} embedding task panicked: {:?}", model_type, e);
                                println!("FoundryActor: This may indicate an out-of-memory condition for {} model", model_type);
                                let _ = respond_to.send(vec![0.0; EMBEDDING_DIM]);
                            }
                        }
                    } else {
                        println!(
                            "FoundryActor WARNING: {} embedding model not loaded, using fallback",
                            model_type
                        );
                        let _ = respond_to.send(vec![0.0; EMBEDDING_DIM]);
                    }
                    
                    // Clear GPU operation status if we held the lock
                    if use_gpu {
                        *self.gpu_guard.current_operation.write().await = None;
                    }
                }
                FoundryMsg::RewarmCurrentModel { respond_to } => {
                    // Re-warm the currently selected LLM model after GPU-intensive operations
                    // (like RAG indexing that may have evicted the model from GPU memory)
                    if let Some(model_id) = &self.model_id {
                        println!("FoundryActor: Re-warming model after GPU operation: {}", model_id);
                        self.prewarm_model_in_background(model_id.clone());
                    } else {
                        println!("FoundryActor: No model selected, skipping re-warm");
                    }
                    let _ = respond_to.send(());
                }
                FoundryMsg::GetGpuEmbeddingModel { respond_to } => {
                    // Acquire GPU mutex to prevent contention with LLM operations
                    let _gpu_lock = self.gpu_guard.mutex.lock().await;
                    *self.gpu_guard.current_operation.write().await = Some("Loading GPU embedding model".to_string());
                    
                    let _ = self.app_handle.emit("gpu-status", json!({
                        "operation": "embed_load",
                        "status": "started"
                    }));
                    
                    // Lazy-load GPU embedding model on demand for RAG indexing
                    // This avoids GPU memory contention at startup and ensures
                    // the model is fresh when needed (not stale from LLM eviction)
                    let result = self.ensure_gpu_embedding_model_loaded().await;
                    
                    *self.gpu_guard.current_operation.write().await = None;
                    let _ = self.app_handle.emit("gpu-status", json!({
                        "operation": "embed_load",
                        "status": "completed"
                    }));
                    
                    let _ = respond_to.send(result);
                }
                FoundryMsg::GetModels { respond_to } => {
                    if self.port.is_none() {
                        // Only retry if service is unreachable (not if models list is empty)
                        self.update_connection_info_with_retry(3, Duration::from_secs(1))
                            .await;
                    }
                    let _ = respond_to.send(self.available_models.clone());
                }
                FoundryMsg::GetModelInfo { respond_to } => {
                    if self.port.is_none() {
                        // Only retry if service is unreachable (not if model info is empty)
                        self.update_connection_info_with_retry(3, Duration::from_secs(1))
                            .await;
                    }
                    let _ = respond_to.send(self.model_info.clone());
                }
                FoundryMsg::GetCachedModels { respond_to } => {
                    // Use REST API to get models (same as available_models)
                    // Convert to CachedModel format for compatibility.
                    // Exclude models known incompatible with the installed Foundry runtime so
                    // they never appear as a selectable option in the UI.
                    let cached: Vec<CachedModel> = self
                        .available_models
                        .iter()
                        .filter(|model_id| !self.is_model_incompatible(model_id))
                        .map(|model_id| CachedModel {
                            alias: model_id.clone(), // Use model_id as alias since REST API doesn't provide aliases
                            model_id: model_id.clone(),
                            incompatible: false,
                            incompatible_reason: None,
                        })
                        .collect();
                    let _ = respond_to.send(cached);
                }
                FoundryMsg::SetModel {
                    model_id,
                    respond_to,
                } => {
                    // Get the current model before switching
                    let old_model_id = self.model_id.clone();
                    
                    // Skip if already on this model
                    if old_model_id.as_ref() == Some(&model_id) {
                        println!("FoundryActor: Model '{}' already selected, skipping switch", model_id);
                        let _ = respond_to.send(true);
                        continue;
                    }
                    
                    // Transition to SwitchingModel state
                    self.transition_model_state(ModelState::SwitchingModel {
                        from: old_model_id.clone(),
                        to: model_id.clone(),
                    });
                    
                    // Unload the previous model first to free VRAM before loading the new one.
                    // Without this, Foundry may try to load the new model while the old one is
                    // still in memory, causing VRAM pressure on systems with limited GPU memory.
                    if let (Some(old_model), Some(port)) = (&old_model_id, self.port) {
                        // Transition to UnloadingModel state
                        self.transition_model_state(ModelState::UnloadingModel {
                            model_id: old_model.clone(),
                            next_model: model_id.clone(),
                        });
                        
                        println!(
                            "FoundryActor: Unloading previous model '{}' before switching to '{}'",
                            old_model, model_id
                        );
                        
                        if let Err(e) = self.unload_model_impl(&self.http_client, port, old_model).await {
                            // Log but don't fail - the new model load may still succeed via Foundry's eviction
                            println!(
                                "FoundryActor: ⚠️ Failed to unload previous model (non-fatal): {}",
                                e
                            );
                        }
                    }
                    
                    // Transition to LoadingModel state
                    self.transition_model_state(ModelState::LoadingModel {
                        model_id: model_id.clone(),
                    });
                    
                    // Update model_id and transition to Ready
                    self.model_id = Some(model_id.clone());
                    self.transition_to_ready(model_id.clone());
                    
                    // Also emit the legacy event for backward compatibility
                    self.emit_model_selected(&model_id);
                    
                    // Pre-warm the model in the background to reduce time-to-first-token
                    self.prewarm_model_in_background(model_id);
                    
                    let _ = respond_to.send(true);
                }
                FoundryMsg::Chat {
                    mlx_sql: _,
                    writing_section,
                    model: requested_model,
                    chat_history_messages,
                    reasoning_effort,
                    native_tool_specs,
                    native_tool_calling_enabled,
                    chat_format_default,
                    chat_format_overrides,
                    respond_to,
                    mut stream_cancel_rx,
                    turn_start,
                } => {
                    // Clone GPU guard to avoid borrow conflicts with self
                    let gpu_guard = self.gpu_guard.clone();
                    
                    // Acquire GPU mutex for LLM inference - this serializes with embedding operations
                    let _gpu_lock = gpu_guard.mutex.lock().await;
                    *gpu_guard.current_operation.write().await = Some("LLM chat inference".to_string());
                    
                    let _ = self.app_handle.emit("gpu-status", json!({
                        "operation": "chat",
                        "status": "started"
                    }));
                    
                    // Emit status immediately when chat request is received
                    let _ = self.app_handle.emit(
                        "chat-stream-status",
                        json!({
                            "phase": "preparing",
                            "message": "Preparing model request..."
                        }),
                    );

                    // Check if we need to restart/reconnect
                    if self.port.is_none() || self.available_models.is_empty() {
                        println!("FoundryActor: No models found or port missing. Attempting to restart service...");
                        
                        // Transition to Reconnecting state to block prompts during reconnection
                        self.transition_to_reconnecting();

                        // First try to just reconnect (maybe service started in meantime)
                        if !self
                            .update_connection_info_with_retry(2, Duration::from_secs(1))
                            .await
                        {
                            // Still not working, restart the service
                            println!("FoundryActor: Quick reconnect failed, restarting service...");

                            // Restart service
                            if let Err(e) = self.restart_service().await {
                                println!("FoundryActor: ❌ Failed to restart service: {:?}", e);
                                println!("FoundryActor: Service restart error details - kind: {:?}", e.kind());
                                let _ = respond_to.send(format!("Error: Failed to restart local model service. Please ensure Foundry is installed: {}", e));
                                continue;
                            }

                            // Update info with longer retry
                            if !self
                                .update_connection_info_with_retry(5, Duration::from_secs(2))
                                .await
                            {
                                let _ = respond_to.send("Error: Could not connect to Foundry service after restart. Please check if Foundry is running.".to_string());
                                continue;
                            }
                        }
                    }

                    if let Some(port) = self.port {
                        // Use the model provided in the request (frontend is source of truth)
                        let model = requested_model.clone();
                        
                        // Check for desync between requested model and actor state
                        if let Some(ref actor_model) = self.model_id {
                            if actor_model != &model {
                                println!(
                                    "[FoundryActor] WARNING: Model desync detected! Request model='{}', Actor model='{}'. Using request model.",
                                    model, actor_model
                                );
                            }
                        } else {
                             println!(
                                "[FoundryActor] WARNING: Actor has no model_id set, using request model='{}'",
                                model
                            );
                        }

                        let desired_chat_format = chat_format_overrides
                            .get(&model)
                            .copied()
                            .unwrap_or(chat_format_default);
                        let supports_responses = Self::model_supports_responses(&model);
                        let effective_chat_format = if desired_chat_format == ChatFormatName::OpenaiResponses
                            && !supports_responses
                        {
                            println!(
                                "[FoundryActor] Model {} does not advertise Responses API; falling back to chat completions",
                                model
                            );
                            ChatFormatName::OpenaiCompletions
                        } else {
                            desired_chat_format
                        };
                        let use_responses_api =
                            matches!(effective_chat_format, ChatFormatName::OpenaiResponses);

                        let url = if use_responses_api {
                            format!("http://127.0.0.1:{}/v1/responses", port)
                        } else {
                            format!("http://127.0.0.1:{}/v1/chat/completions", port)
                        };
                        let verbose_logging = is_verbose_logging_enabled();

                        // Log incoming messages for debugging
                        println!(
                            "\n[FoundryActor] Received {} message(s){}",
                            chat_history_messages.len(),
                            if verbose_logging {
                                ":"
                            } else {
                                " (details suppressed; set LOG_VERBOSE=1 for previews)"
                            }
                        );
                        if verbose_logging {
                            for (i, msg) in chat_history_messages.iter().enumerate() {
                                let preview: String = msg.content.chars().take(100).collect();
                                println!(
                                    "  [{}] role={}, len={}, preview: {}...",
                                    i,
                                    msg.role,
                                    msg.content.len(),
                                    preview
                                );
                            }
                        } else {
                            let system_count = chat_history_messages
                                .iter()
                                .filter(|m| m.role == "system")
                                .count();
                            let user_count = chat_history_messages
                                .iter()
                                .filter(|m| m.role == "user")
                                .count();
                            let assistant_count = chat_history_messages
                                .iter()
                                .filter(|m| m.role == "assistant")
                                .count();
                            println!(
                                "[FoundryActor] Message roles | system={} | user={} | assistant={}",
                                system_count, user_count, assistant_count
                            );
                            if let Some(last_user) =
                                chat_history_messages.iter().rev().find(|m| m.role == "user")
                            {
                                let preview: String =
                                    last_user.content.chars().take(120).collect();
                                let truncated = last_user.content.len() > preview.len();
                                println!(
                                    "[FoundryActor] Latest user message (len={}): \"{}{}\"",
                                    last_user.content.len(),
                                    preview,
                                    if truncated { "..." } else { "" }
                                );
                            }
                        }

                        // For reasoning models, ensure we have a system message that instructs
                        // the model to provide a final answer after thinking
                        let mut messages = chat_history_messages.clone();
                        let has_system_msg = messages.iter().any(|m| m.role == "system");

                        println!("[FoundryActor] has_system_msg={}", has_system_msg);

                        if !has_system_msg {
                            // Prepend system message
                            println!(
                                "[FoundryActor] WARNING: No system message found, adding default!"
                            );
                            messages.insert(
                                0,
                                crate::protocol::ChatMessage {
                                    role: "system".to_string(),
                                    content: "You are a helpful AI assistant.".to_string(),
                                    system_prompt: None,
                                    tool_calls: None,
                                    tool_call_id: None,
                                },
                            );
                        } else {
                            // Log the actual system message being used
                            if let Some(sys_msg) = messages.iter().find(|m| m.role == "system") {
                                let content = sys_msg.content.clone();
                                self.log_with_diff(
                                    "FoundryActor:SystemPrompt",
                                    &content,
                                    &self.logging_persistence.last_logged_system_prompt,
                                )
                                .await;
                            }
                        }

                        // Get model info for this model
                        let model_info = self.model_info.iter().find(|m| m.id == model).cloned();

                        // Determine capabilities from model info or heuristics
                        let model_supports_reasoning = model_info
                            .as_ref()
                            .map(|m| m.reasoning)
                            .unwrap_or_else(|| model.to_lowercase().contains("reasoning"));

                        let model_supports_tools =
                            model_info.as_ref().map(|m| m.tool_calling).unwrap_or(false);

                        let supports_reasoning_effort = model_info
                            .as_ref()
                            .map(|m| m.supports_reasoning_effort)
                            .unwrap_or(false);

                        let model_family = model_info
                            .as_ref()
                            .map(|m| m.family)
                            .unwrap_or(ModelFamily::Generic);

                        // Only use native tools if model supports them, tools were provided, and native tool calling is enabled.
                        let use_native_tools = model_supports_tools
                            && native_tool_calling_enabled
                            && native_tool_specs
                                .as_ref()
                                .map(|t| !t.is_empty())
                                .unwrap_or(false);

                        println!("[FoundryActor] Model: {} | family: {:?} | reasoning: {} | tools: {} | reasoning_effort: {}",
                            model, model_family, model_supports_reasoning, use_native_tools, supports_reasoning_effort);

                        // ---- SDK backend chat fast-path ----
                        // Reuse all the message prep + capability derivation above, but stream
                        // through the SDK's typed ChatClient instead of HTTP/SSE. Native tool
                        // calls are re-emitted as <tool_call> text by the backend, so downstream
                        // parsing is unchanged. A deterministic Server error (incl. generation
                        // failures like qwen3.5's WebGPU bug) feeds the version-keyed blocklist
                        // and triggers fallback — mirroring the CLI 5xx behavior.
                        if let Some(sdk) = &self.sdk {
                            // Between turns only (this holds the GPU lock, so nothing else is running): give back
                            // the memory the engine kept. Falls back to the loaded model if the reload fails.
                            {
                                let app = self.app_handle.clone();
                                let outcome = super::backend::reload_policy::reload_if_memory_low(
                                    &**sdk,
                                    &super::backend::reload_policy::process_governor(),
                                    &model,
                                    turn_start,
                                    &super::backend::reload_policy::ReloadConfig::from_env(),
                                    || super::memory_budget::probe().free_gpu_mb,
                                    &move |text| {
                                        let _ = app.emit(
                                            "chat-stream-status",
                                            json!({ "phase": "refreshing_model", "message": format!("{text}...") }),
                                        );
                                    },
                                )
                                .await;
                                if let super::backend::reload_policy::ReloadOutcome::Failed { reason, model_usable } = &outcome {
                                    println!("[FoundryActor] model reload did not complete (model still usable: {model_usable}): {reason}");
                                }
                            }
                            let _ = self.app_handle.emit(
                                "chat-stream-status",
                                json!({ "phase": "generating", "message": "Generating response..." }),
                            );
                            let req = super::backend::ChatStreamRequest {
                                model: model.clone(),
                                family: model_family,
                                messages: messages.clone(),
                                tools: native_tool_specs.clone(),
                                use_native_tools,
                                supports_reasoning: model_supports_reasoning,
                                supports_reasoning_effort,
                                reasoning_effort: reasoning_effort.clone(),
                                use_responses_api: false,
                                writing_section,
                            };
                            // Leaves a trace that survives a native crash (see run_state.rs).
                            crate::run_state::mark_chatting(&model);
                            if crate::engine_health::test_fault("crash-mid-turn") {
                                crate::crash_capture::die_like_a_native_fault();
                            }
                            let outcome = super::backend::chat_stream_ending_orphans(
                                &**sdk,
                                req,
                                respond_to.clone(),
                                stream_cancel_rx,
                            )
                            .await;
                            crate::run_state::mark_idle();
                            if outcome.error.is_none() && !outcome.cancelled {
                                self.forget_native_crashes(&model).await;
                                // The engine's files on disk just worked: record them (once per run).
                                static RECORDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                                if !crate::engine_health::gpu_off() && !RECORDED.swap(true, std::sync::atomic::Ordering::SeqCst) {
                                    tokio::task::spawn_blocking(crate::engine_health::note_good_session);
                                }
                            }
                            if outcome.error.is_none() && !outcome.cancelled {
                                super::failure_strikes::failure_strikes().clear(&model);
                            }
                            if let Some(be) = outcome.error {
                                let msg = be.message().to_string();
                                println!("[FoundryActor] SDK chat error: {}", msg);
                                // The loop reads this when the stream closes: the turn failed, it did not just end.
                                if !outcome.cancelled {
                                    crate::turn_failure::note_engine_error(be.turn_error());
                                }
                                // Notices go out-of-band (`chat-notice`): anything sent through
                                // `respond_to` is saved as an assistant message and replayed to
                                // the next model as history.
                                if be.is_cancelled() {
                                    // Not the model's fault: no blocklist, no fallback.
                                } else if be.is_server()
                                    && !model.to_lowercase().contains(DEFAULT_FALLBACK_MODEL)
                                    && !super::failure_strikes::should_blocklist(
                                        super::failure_strikes::failure_strikes().record(&model),
                                    )
                                {
                                    // First generation failure: could be a one-off. Don't
                                    // blocklist or switch yet; a second in a row will.
                                    self.emit_chat_notice(
                                        "warning",
                                        "The model hit an error while answering. Try again; if it fails a second time it will be marked as not working on this PC.",
                                    );
                                } else if be.is_server()
                                    && !model.to_lowercase().contains(DEFAULT_FALLBACK_MODEL)
                                {
                                    self.mark_model_incompatible(&model, &msg).await;
                                    self.emit_model_fallback_required(&model, &msg);
                                    self.emit_chat_notice(
                                        "warning",
                                        "This model isn't compatible with your Foundry Local runtime. Switching to a supported model…",
                                    );
                                } else if be.is_context_overflow() {
                                    self.emit_chat_notice(
                                        "warning",
                                        "This conversation is too long for the selected model's context window. Start a new chat or pick a model with a larger context.",
                                    );
                                } else {
                                    self.emit_chat_notice("error", &format!("Error: {}", msg));
                                }
                            }
                            continue;
                        }

                        if use_native_tools {
                            let tool_names: Vec<&str> = native_tool_specs
                                .as_ref()
                                .map(|t| t.iter().map(|tool| tool.function.name.as_str()).collect())
                                .unwrap_or_default();
                            println!(
                                "[FoundryActor] Including {} native tools: {:?}",
                                tool_names.len(),
                                tool_names
                            );

                            // Log tool specs with diff logic
                            if let Some(specs) = &native_tool_specs {
                                if let Ok(specs_json) = serde_json::to_string_pretty(specs) {
                                    self.log_with_diff(
                                        "FoundryActor:ToolsJSON",
                                        &specs_json,
                                        &self.logging_persistence.last_logged_tools_json,
                                    )
                                    .await;
                                }
                            }
                        } else if native_tool_specs
                            .as_ref()
                            .map(|t| !t.is_empty())
                            .unwrap_or(false)
                        {
                            println!("[FoundryActor] Model does NOT support native tool calling, falling back to text-based tools");
                        }

                        // Log the start of completion with first 128 chars of the last user message
                        if let Some(last_user_msg) =
                            messages.iter().rev().find(|m| m.role == "user")
                        {
                            let preview: String = last_user_msg.content.chars().take(128).collect();
                            println!(
                                "[FoundryActor] 🚀 Starting completion: \"{}{}\"",
                                preview,
                                if last_user_msg.content.len() > 128 {
                                    "..."
                                } else {
                                    ""
                                }
                            );
                        }
                        use std::io::Write;
                        let request_start = std::time::Instant::now();
                        println!(
                            "[FoundryActor] Sending streaming request to Foundry at {}",
                            url
                        );
                        let _ = std::io::stdout().flush();

                        // Emit status: sending request to model
                        let _ = self.app_handle.emit(
                            "chat-stream-status",
                            json!({
                                "phase": "sending",
                                "message": "Sending request to model..."
                            }),
                        );

                        let client_clone = self.http_client.clone();
                        let respond_to_clone = respond_to.clone();

                        // Retry logic with exponential backoff for 4XX errors
                        const MAX_RETRIES: u32 = 3;
                        let mut retry_delay = Duration::from_secs(2);
                        let mut last_error: Option<String>;

                        for attempt in 1..=MAX_RETRIES {
                            // Rebuild URL in case port changed after restart
                            let current_url = if let Some(p) = self.port {
                                if use_responses_api {
                                    format!("http://127.0.0.1:{}/v1/responses", p)
                                } else {
                                    format!("http://127.0.0.1:{}/v1/chat/completions", p)
                                }
                            } else {
                                url.clone()
                            };

                            // Rebuild body in case anything changed after restart
                            let body_build_start = std::time::Instant::now();
                            let current_body = build_foundry_chat_request_body(
                                &model,
                                model_family,
                                &messages,
                                &native_tool_specs,
                                use_native_tools,
                                model_supports_reasoning,
                                supports_reasoning_effort,
                                &reasoning_effort,
                                use_responses_api,
                            );
                            let body_build_elapsed = body_build_start.elapsed();

                            // Note: Request body logging moved to log_with_diff for system prompt and tools JSON
                            // to keep logs clean. Enable RUST_LOG=debug for full request body if needed.

                            let send_start = std::time::Instant::now();
                            match client_clone
                                .post(&current_url)
                                .json(&current_body)
                                .send()
                                .await
                            {
                                Ok(mut resp) => {
                                    let send_elapsed = send_start.elapsed();
                                    let total_elapsed = request_start.elapsed();
                                    println!(
                                        "[FoundryActor] ⏱️  Request timing: body_build={:?}, http_send={:?}, total={:?}",
                                        body_build_elapsed, send_elapsed, total_elapsed
                                    );
                                    let _ = std::io::stdout().flush();

                                    // Emit status: model is responding
                                    let _ = self.app_handle.emit(
                                        "chat-stream-status",
                                        json!({
                                            "phase": "streaming",
                                            "message": "Generating response...",
                                            "time_to_first_response_ms": total_elapsed.as_millis() as u64
                                        }),
                                    );
                                    let status = resp.status();

                                    // Handle 4XX client errors with retry and service restart
                                    if status.is_client_error() {
                                        let text = resp.text().await.unwrap_or_default();
                                        println!(
                                            "FoundryActor: 4XX error ({}) on attempt {}/{}: {}",
                                            status, attempt, MAX_RETRIES, text
                                        );
                                        last_error = Some(format!("HTTP {}: {}", status, text));

                                        if attempt < MAX_RETRIES {
                                            // Restart service and re-detect port/EPs
                                            println!("FoundryActor: Restarting service due to 4XX error...");
                                            if let Err(e) = self.restart_service().await {
                                                println!(
                                                    "FoundryActor: Service restart failed: {}",
                                                    e
                                                );
                                            }

                                            // Re-detect port and EPs after restart
                                            let status = self.detect_port_and_eps().await;
                                            self.port = status.port;
                                            self.registered_eps = status.registered_eps;
                                            self.valid_eps = status.valid_eps;

                                            println!(
                                                "FoundryActor: Waiting {:?} before retry...",
                                                retry_delay
                                            );
                                            sleep(retry_delay).await;
                                            retry_delay = Duration::from_millis(
                                                (retry_delay.as_millis() as f64 * 1.5) as u64,
                                            )
                                            .min(Duration::from_secs(10));
                                            continue;
                                        } else {
                                            // Retries exhausted for 4XX error - suggest fallback
                                            let error_msg = format!("HTTP {} after {} retries: {}", status, MAX_RETRIES, text);
                                            if !model.to_lowercase().contains(DEFAULT_FALLBACK_MODEL) {
                                                self.emit_model_fallback_required(&model, &error_msg);
                                            }
                                        }
                                    } else if !status.is_success() {
                                        // Other non-success errors (5XX, etc.)
                                        let text = resp.text().await.unwrap_or_default();
                                        println!("Foundry error ({}): {}", status, text);
                                        // Emit fallback suggestion for 5XX errors so the frontend
                                        // auto-switches to a known-good model. We do NOT blocklist
                                        // here: the model already loaded, so a mid-chat 5xx is more
                                        // likely transient than a true incompatibility (those are
                                        // caught and recorded at load time in load_model_impl).
                                        let error_msg = format!("HTTP {}: {}", status, text);
                                        if !model.to_lowercase().contains(DEFAULT_FALLBACK_MODEL) {
                                            self.emit_model_fallback_required(&model, &error_msg);
                                            // Show a friendly message instead of the raw HTTP/JSON
                                            // body; the fallback listener switches models from here.
                                            self.emit_chat_notice(
                                                "warning",
                                                "The current model ran into a problem with your Foundry Local runtime. Switching to a supported model…",
                                            );
                                        } else {
                                            let _ = respond_to_clone.send(format!("Error: {}", text));
                                        }
                                        break;
                                    } else {
                                        // Success - stream the response
                                        let mut buffer = String::new();
                                        let mut streaming_tool_calls =
                                            StreamingToolCalls::default();
                                        let stream_start = std::time::Instant::now();
                                        let mut token_count: usize = 0;
                                        let mut last_token_time = stream_start;
                                        let mut last_progress_log = stream_start;
                                        println!(
                                            "[FoundryActor] 📡 Stream started (time_to_first_response={:?})",
                                            request_start.elapsed()
                                        );
                                        let _ = std::io::stdout().flush();

                                        // Note: Tool calls can arrive in two formats:
                                        // 1. Text-based: in content field as <tool_call>JSON</tool_call>
                                        // 2. Native OpenAI: in delta.tool_calls array (accumulated here)

                                        let mut stream_cancelled = false;
                                        'stream_loop: loop {
                                            tokio::select! {
                                                biased;

                                                // Check for cancellation (higher priority)
                                                _ = stream_cancel_rx.changed() => {
                                                    if *stream_cancel_rx.borrow() {
                                                        let elapsed = stream_start.elapsed();
                                                        println!("[FoundryActor] 🛑 Stream CANCELLED by user after {} tokens in {:.2}s",
                                                            token_count, elapsed.as_secs_f64());
                                                        let _ = std::io::stdout().flush();
                                                        stream_cancelled = true;
                                                        break 'stream_loop;
                                                    }
                                                }

                                                // Read next chunk from HTTP stream
                                                chunk_result = resp.chunk() => {
                                                    match chunk_result {
                                                        Ok(Some(chunk)) => {
                                                            if let Ok(s) = String::from_utf8(chunk.to_vec()) {
                                                                buffer.push_str(&s);

                                                                // Process lines
                                                                while let Some(idx) = buffer.find('\n') {
                                                                    let line = buffer[..idx].to_string();
                                                                    buffer = buffer[idx + 1..].to_string();

                                                                    let trimmed = line.trim();
                                                                    if trimmed.starts_with("data: ") {
                                                                        let data = &trimmed["data: ".len()..];
                                                                        if data == "[DONE]" {
                                                                            let elapsed = stream_start.elapsed();
                                                                            println!("[FoundryActor] ✅ Stream DONE. {} tokens in {:.2}s ({:.1} tok/s)",
                                                                                token_count,
                                                                                elapsed.as_secs_f64(),
                                                                                token_count as f64 / elapsed.as_secs_f64());
                                                                            let _ = std::io::stdout().flush();
                                                                            break 'stream_loop;
                                                                        }
                                                                        if let Ok(json) = serde_json::from_str::<serde_json::Value>(data) {
                                                                        if let Some(content) =
                                                                            extract_text_from_stream_chunk(&json, use_responses_api)
                                                                        {
                                                                            if !content.is_empty() {
                                                                                token_count += 1;
                                                                                last_token_time = std::time::Instant::now();

                                                                                let _ = respond_to_clone.send(content);

                                                                                // Log progress every 5 seconds (verbose only)
                                                                                if verbose_logging
                                                                                    && last_progress_log.elapsed()
                                                                                        >= Duration::from_secs(5)
                                                                                {
                                                                                    let elapsed = stream_start.elapsed();
                                                                                    println!("[FoundryActor] 📊 Streaming: {} tokens so far ({:.2}s elapsed, {:.1} tok/s)",
                                                                                        token_count,
                                                                                        elapsed.as_secs_f64(),
                                                                                        token_count as f64 / elapsed.as_secs_f64());
                                                                                    let _ = std::io::stdout().flush();
                                                                                    last_progress_log = std::time::Instant::now();
                                                                                }
                                                                            }
                                                                        }

                                                                            // Accumulate native OpenAI tool calls (delta.tool_calls)
                                                                            if let Some(tool_calls) = json["choices"][0]["delta"]["tool_calls"].as_array() {
                                                                                streaming_tool_calls.process_streaming_tool_call_delta(tool_calls);
                                                                            }
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                        }
                                                        Ok(None) => {
                                                            // Stream ended naturally (connection closed)
                                                            println!("[FoundryActor] Stream ended (connection closed)");
                                                            let _ = std::io::stdout().flush();
                                                            break 'stream_loop;
                                                        }
                                        Err(e) => {
                                            println!("[FoundryActor] ❌ Stream error: {:?}", e);
                                            println!(
                                                "[FoundryActor] Stream error details - is_timeout: {}, is_connect: {}, is_decode: {}",
                                                e.is_timeout(), e.is_connect(), e.is_decode()
                                            );
                                            let _ = std::io::stdout().flush();
                                            break 'stream_loop;
                                        }
                                                    }
                                                }
                                            }
                                        }

                                        // If cancelled, skip the post-stream processing
                                        if stream_cancelled {
                                            break; // Exit retry loop
                                        }

                                        // Log if stream ended without DONE marker
                                        let total_elapsed = stream_start.elapsed();
                                        let since_last_token = last_token_time.elapsed();
                                        if since_last_token > Duration::from_secs(1)
                                            && token_count > 0
                                        {
                                            println!("[FoundryActor] ⚠️ Stream ended. Last token was {:.2}s ago. Total: {} tokens in {:.2}s", 
                                                since_last_token.as_secs_f64(),
                                                token_count,
                                                total_elapsed.as_secs_f64());
                                            let _ = std::io::stdout().flush();
                                        }

                                        // After stream ends, emit any accumulated native tool calls as text
                                        // so the existing agentic loop parser can detect them
                                        if !streaming_tool_calls.is_empty() {
                                            let native_calls =
                                                streaming_tool_calls.into_parsed_calls();
                                            println!("[FoundryActor] Emitting {} native tool calls as text", native_calls.len());
                                            for call in &native_calls {
                                                // Emit in <tool_call> format for parser compatibility
                                                let tool_call_text = format!(
                                                    "\n<tool_call>{{\"name\": \"{}\", \"arguments\": {}}}</tool_call>\n",
                                                    call.tool,
                                                    serde_json::to_string(&call.arguments).unwrap_or_else(|_| "{}".to_string())
                                                );
                                                let _ = respond_to_clone.send(tool_call_text);
                                            }
                                        }

                                        println!("Foundry stream loop finished.");
                                        break; // Success, exit retry loop
                                    }
                                }
                                Err(e) => {
                                    println!(
                                        "FoundryActor: ❌ Failed to call Foundry (attempt {}/{}): {:?}",
                                        attempt, MAX_RETRIES, e
                                    );
                                    println!(
                                        "FoundryActor: Request error details - url: {}, is_timeout: {}, is_connect: {}, is_request: {}, is_body: {}",
                                        current_url, e.is_timeout(), e.is_connect(), e.is_request(), e.is_body()
                                    );
                                    if let Some(status) = e.status() {
                                        println!("FoundryActor: Error had HTTP status: {}", status);
                                    }
                                    last_error = Some(format!("Connection error: {:?}", e));

                                    if attempt < MAX_RETRIES {
                                        // Restart service on connection errors too
                                        println!("FoundryActor: Restarting service due to connection error...");
                                        if let Err(restart_err) = self.restart_service().await {
                                            println!(
                                                "FoundryActor: Service restart failed: {}",
                                                restart_err
                                            );
                                        }

                                        // Re-detect port and EPs
                                        let status = self.detect_port_and_eps().await;
                                        self.port = status.port;
                                        self.registered_eps = status.registered_eps;
                                        self.valid_eps = status.valid_eps;

                                        sleep(retry_delay).await;
                                        retry_delay = Duration::from_millis(
                                            (retry_delay.as_millis() as f64 * 1.5) as u64,
                                        )
                                        .min(Duration::from_secs(10));
                                        continue;
                                    }
                                }
                            }

                            // If we get here with an error after max retries, report it
                            if let Some(err) = &last_error {
                                if attempt == MAX_RETRIES {
                                    // Emit fallback suggestion for connection errors after retries exhausted
                                    if !model.to_lowercase().contains(DEFAULT_FALLBACK_MODEL) {
                                        self.emit_model_fallback_required(&model, err);
                                    }
                                    let _ = respond_to_clone.send(format!(
                                        "Error after {} retries: {}",
                                        MAX_RETRIES, err
                                    ));
                                }
                            }
                            break;
                        }
                    } else {
                        println!("Foundry endpoint not available (port not found).");
                        // Emit fallback when Foundry endpoint not available
                        if !requested_model.to_lowercase().contains(DEFAULT_FALLBACK_MODEL) {
                            self.emit_model_fallback_required(&requested_model, "Foundry endpoint not available");
                        }
                        let _ = respond_to.send("The local model service is not available. Please check if Foundry is installed and running.".to_string());
                    }
                    
                    // Clear GPU operation status (use cloned guard)
                    *gpu_guard.current_operation.write().await = None;
                    let _ = self.app_handle.emit("gpu-status", json!({
                        "operation": "chat",
                        "status": "completed"
                    }));
                }
                FoundryMsg::DownloadModel {
                    model_name,
                    respond_to,
                } => {
                    println!("FoundryActor: Downloading model: {}", model_name);
                    if let Some(port) = self.port {
                        let result = self.download_model_impl(&self.http_client, port, &model_name).await;
                        // Refresh the models list after successful download
                        if result.is_ok() {
                            let models = self.get_models_via_rest(port).await;
                            self.available_models = models.iter().map(|m| m.id.clone()).collect();
                            println!(
                                "FoundryActor: Refreshed models list after download, {} models available",
                                self.available_models.len()
                            );
                            // Notify frontend that available models have changed
                            self.emit_available_models_changed(&self.available_models);
                        }
                        let _ = respond_to.send(result);
                    } else {
                        let _ = respond_to.send(Err("Foundry service not available".to_string()));
                    }
                }
                FoundryMsg::LoadModel {
                    model_name,
                    respond_to,
                } => {
                    // Transition to LoadingModel state BEFORE acquiring lock
                    self.transition_model_state(ModelState::LoadingModel {
                        model_id: model_name.clone(),
                    });
                    
                    // Perform the actual model load with GPU lock
                    let load_result = {
                        // Acquire GPU mutex for model loading
                        let _gpu_lock = self.gpu_guard.mutex.lock().await;
                        *self.gpu_guard.current_operation.write().await = Some(format!("Loading model: {}", model_name));
                        
                        let _ = self.app_handle.emit("gpu-status", json!({
                            "operation": "load_model",
                            "model": &model_name,
                            "status": "started"
                        }));
                        
                        println!("FoundryActor: Loading model into VRAM: {}", model_name);
                        let result = if let Some(port) = self.port {
                            self.load_model_impl(&self.http_client, port, &model_name).await
                        } else {
                            Err("Foundry service not available".to_string())
                        };
                        
                        *self.gpu_guard.current_operation.write().await = None;
                        let _ = self.app_handle.emit("gpu-status", json!({
                            "operation": "load_model",
                            "model": &model_name,
                            "status": "completed"
                        }));
                        
                        result
                        // _gpu_lock released here
                    };
                    
                    // Now update state after lock is released
                    match &load_result {
                        Ok(()) => {
                            self.model_id = Some(model_name.clone());
                            self.transition_to_ready(model_name.clone());
                            self.emit_model_selected(&model_name);
                            println!("FoundryActor: Updated selected model to: {}", model_name);
                        }
                        Err(e) => {
                            if e.contains("service not available") {
                                self.transition_to_service_unavailable(e.clone());
                            } else {
                                self.transition_to_error(
                                    e.clone(),
                                    self.model_id.clone(),
                                );
                            }
                        }
                    }
                    let _ = respond_to.send(load_result);
                }
                FoundryMsg::GetLoadedModels { respond_to } => {
                    println!("FoundryActor: Getting loaded models");
                    if let Some(port) = self.port {
                        let models = self.get_loaded_models_impl(&self.http_client, port).await;
                        let _ = respond_to.send(models);
                    } else {
                        let _ = respond_to.send(Vec::new());
                    }
                }
                FoundryMsg::GetCurrentModel { respond_to } => {
                    // Return the ModelInfo for the currently selected model
                    let current = self
                        .model_id
                        .as_ref()
                        .and_then(|id| self.model_info.iter().find(|m| &m.id == id).cloned());
                    println!(
                        "FoundryActor: GetCurrentModel returning: {:?}",
                        current.as_ref().map(|m| &m.id)
                    );
                    let _ = respond_to.send(current);
                }
                FoundryMsg::GetModelState { respond_to } => {
                    // Return the current model state machine state
                    let _ = respond_to.send(self.model_state.clone());
                }
                FoundryMsg::RefreshConnectionInfo { respond_to } => {
                    let ok = self.update_connection_info().await;
                    let _ = respond_to.send(ok);
                }
                FoundryMsg::Reload { respond_to } => {
                    println!("FoundryActor: Reloading foundry service...");
                    
                    // Transition to ServiceRestarting state
                    self.transition_to_service_restarting();

                    // Restart the service
                    let result = match self.restart_service().await {
                        Ok(()) => {
                            // Re-detect port, endpoints, and available models after restart
                            if self.update_connection_info().await {
                                println!("FoundryActor: Service reloaded successfully. Port: {:?}, Models: {}", 
                                    self.port, self.available_models.len());
                                
                                // Transition to Ready with current model if we have one
                                if let Some(ref model_id) = self.model_id {
                                    self.transition_to_ready(model_id.clone());
                                } else if !self.available_models.is_empty() {
                                    // Select first available model if none selected
                                    let first_model = self.available_models[0].clone();
                                    self.model_id = Some(first_model.clone());
                                    self.transition_to_ready(first_model);
                                } else {
                                    // Service is up but no models available
                                    self.transition_to_error(
                                        "No models available after restart".to_string(),
                                        None,
                                    );
                                }
                                Ok(())
                            } else {
                                self.transition_to_service_unavailable(
                                    "Could not reconnect after restart".to_string()
                                );
                                Err("Failed to reconnect after restart".to_string())
                            }
                        }
                        Err(e) => {
                            println!("FoundryActor: ❌ Failed to reload service: {:?}", e);
                            println!("FoundryActor: Reload service error details - kind: {:?}", e.kind());
                            self.transition_to_service_unavailable(format!("Restart failed: {}", e));
                            Err(format!("Failed to reload service: {}", e))
                        }
                    };

                    let _ = respond_to.send(result);
                }
                FoundryMsg::GetCatalogModels { respond_to } => {
                    println!("FoundryActor: Getting catalog models");
                    if let Some(port) = self.port {
                        let mut catalog = self.get_catalog_models_impl(&self.http_client, port).await;
                        // Annotate (don't hide) models known incompatible with this Foundry
                        // version so the Models tab can grey them out and disable download.
                        let version = self.current_foundry_version();
                        for model in catalog.iter_mut() {
                            if self.is_model_incompatible(&model.name) {
                                model.incompatible = true;
                                model.incompatible_reason = Some(
                                    self.incompatible_reason_for(&model.name).unwrap_or_else(|| {
                                        format!(
                                            "Not supported by your installed Foundry Local version ({})",
                                            version
                                        )
                                    }),
                                );
                            }
                        }
                        let _ = respond_to.send(catalog);
                    } else {
                        let _ = respond_to.send(Vec::new());
                    }
                }
                FoundryMsg::UnloadModel {
                    model_name,
                    respond_to,
                } => {
                    // Acquire GPU mutex for model unloading
                    let _gpu_lock = self.gpu_guard.mutex.lock().await;
                    *self.gpu_guard.current_operation.write().await = Some(format!("Unloading model: {}", model_name));
                    
                    println!("FoundryActor: Unloading model: {}", model_name);
                    if let Some(port) = self.port {
                        let result = self.unload_model_impl(&self.http_client, port, &model_name).await;
                        let _ = respond_to.send(result);
                    } else {
                        let _ = respond_to.send(Err("Foundry service not available".to_string()));
                    }
                    
                    *self.gpu_guard.current_operation.write().await = None;
                }
                FoundryMsg::UnloadCurrentLlm { respond_to } => {
                    // Unload the currently selected LLM to free GPU memory for embedding operations
                    // This prevents Metal context contention between Foundry Local's LLM and
                    // fastembed's ONNX Runtime + CoreML for GPU embeddings.
                    if let Some(ref model_name) = self.model_id {
                        println!("╔══════════════════════════════════════════════════════════════╗");
                        println!("║  UNLOADING LLM FOR GPU EMBEDDING: {}  ", model_name);
                        println!("╚══════════════════════════════════════════════════════════════╝");
                        
                        *self.gpu_guard.current_operation.write().await = Some(format!("Unloading LLM for embedding: {}", model_name));
                        
                        let model_name_clone = model_name.clone();
                        if let Some(port) = self.port {
                            match self.unload_model_impl(&self.http_client, port, &model_name_clone).await {
                                Ok(()) => {
                                    println!("FoundryActor: LLM unloaded successfully, GPU memory freed for embedding");
                                    let _ = respond_to.send(Ok(Some(model_name_clone)));
                                }
                                Err(e) => {
                                    println!("FoundryActor: ⚠️ WARNING - Failed to unload LLM: {}", e);
                                    println!("FoundryActor: LLM unload failed, but continuing - embedding may still work, just slower");
                                    // Return Ok anyway - the embedding may still work, just slower
                                    let _ = respond_to.send(Ok(Some(model_name_clone)));
                                }
                            }
                        } else {
                            // No port means service isn't running, so nothing to unload
                            let _ = respond_to.send(Ok(Some(model_name_clone)));
                        }
                        
                        *self.gpu_guard.current_operation.write().await = None;
                    } else {
                        println!("FoundryActor: No LLM currently loaded, nothing to unload");
                        let _ = respond_to.send(Ok(None));
                    }
                }
                FoundryMsg::GetServiceStatus { respond_to } => {
                    println!("FoundryActor: Getting service status");
                    if let Some(port) = self.port {
                        let result = self.get_service_status_impl(&self.http_client, port).await;
                        let _ = respond_to.send(result);
                    } else {
                        let _ = respond_to.send(Err("Foundry service not available".to_string()));
                    }
                }
                FoundryMsg::RemoveCachedModel {
                    model_name,
                    respond_to,
                } => {
                    println!("FoundryActor: Removing cached model: {}", model_name);
                    let result = self.remove_cached_model_impl(&model_name).await;
                    // Refresh the models list after successful removal
                    if result.is_ok() {
                        if let Some(port) = self.port {
                            let models = self.get_models_via_rest(port).await;
                            self.available_models = models.iter().map(|m| m.id.clone()).collect();
                            println!(
                                "FoundryActor: Refreshed models list after removal, {} models available",
                                self.available_models.len()
                            );
                            // Notify frontend that available models have changed
                            self.emit_available_models_changed(&self.available_models);
                        }
                    }
                    let _ = respond_to.send(result);
                }
            }
        }
    }

    async fn update_connection_info(&mut self) -> bool {
        // Get port and EPs from foundry service status
        let status = self.detect_port_and_eps().await;
        self.port = status.port;
        self.registered_eps = status.registered_eps;
        self.valid_eps = status.valid_eps;

        if let Some(p) = self.port {
            println!("Foundry service detected on port {}", p);
            println!("FoundryActor: Valid EPs: {:?}", self.valid_eps);

            // Resolve the Foundry version once and prune blocklist entries from other
            // versions, so a runtime upgrade re-evaluates previously-incompatible models.
            // Done here (not just at model selection) so the version is cached for the
            // whole session and `is_model_incompatible` never re-spawns a subprocess.
            self.ensure_foundry_version_and_prune_blocklist().await;

            if self.valid_eps.is_empty() {
                println!(
                    "FoundryActor: Warning - no valid EPs available, models may not be loadable"
                );
            }

            // Always check REST API for downloaded models (they can be listed even without EPs)
            let models = self.get_models_via_rest(p).await;

            if models.is_empty() {
                println!("FoundryActor: No models found via REST API");
                // Return true to indicate service is running but with no models
                // The frontend will handle showing help to the user
                self.available_models = Vec::new();
                self.model_info = Vec::new();
                // Without this the model stayed "Initializing" for good: the UI spun on
                // "Connecting to Foundry" with nothing to act on.
                if self.model_id.is_none() && matches!(self.model_state, ModelState::Initializing) {
                    let hint = if crate::engine_health::gpu_off() {
                        " GPU acceleration is switched off, so only CPU models are listed."
                    } else {
                        ""
                    };
                    self.transition_to_error(
                        format!(
                            "No downloaded models were found.{hint} Download {} or {} (Settings > Models), or use Repair in Settings > Models if models were there before.",
                            DEFAULT_MODEL, DEFAULT_FALLBACK_MODEL
                        ),
                        None,
                    );
                }
                return true; // Service is reachable, just no models cached
            }

            // Build available_models and model_info from REST API response
            self.available_models = models.iter().map(|m| m.id.clone()).collect();

            // Build model info with inferred capabilities from model names
            self.model_info = models.iter()
                .map(|model_obj| {
                    let id = model_obj.id.clone();
                    let id_lower = id.to_lowercase();

                    // Detect model family from ID
                    let family = ModelFamily::from_model_id(&id);

                    // Infer tool calling support from model name
                    // Most modern instruction-tuned models support tool calling
                    // Either natively or via text-based format (Hermes-style <tool_call>)
                    let mut tool_calling = id_lower.contains("instruct")
                        || id_lower.contains("coder")
                        || id_lower.contains("qwen")
                        || id_lower.contains("phi")
                        || id_lower.contains("granite")
                        || id_lower.contains("llama")
                        || id_lower.contains("mistral")
                        || id_lower.contains("gemma")
                        || id_lower.contains("chat");

                    // Check for supportsToolCalling tag from Foundry
                    let supports_tool_calling = model_obj.tags.iter().any(|t| t == "supportsToolCalling");
                    if supports_tool_calling {
                        println!("FoundryActor: Model {} explicitly supports tool calling via tag", id);
                        tool_calling = true;
                    }

                    // Determine tool format based on model family and capabilities
                    // Note: This should match the format expected by model_profiles.rs
                    let tool_format = if !tool_calling {
                        ToolFormat::TextBased
                    } else {
                        match family {
                            // Mistral, LLaMA use Hermes-style <tool_call> format
                            ModelFamily::GptOss => ToolFormat::Hermes,
                            // Qwen3.5+ speaks XML, older Qwen speaks Hermes JSON (see model_profiles.rs)
                            ModelFamily::Qwen => crate::model_profiles::resolve_profile(&id).tool_call_format,
                            ModelFamily::Gemma => ToolFormat::Gemini,
                            ModelFamily::Phi => ToolFormat::Hermes,
                            ModelFamily::Granite => ToolFormat::Granite,
                            ModelFamily::Generic => ToolFormat::Hermes,
                        }
                    };

                    // Infer reasoning support from model name
                    let reasoning = id_lower.contains("reasoning");

                    // Determine reasoning format based on model family
                    let reasoning_format = if !reasoning {
                        ReasoningFormat::None
                    } else {
                        match family {
                            ModelFamily::GptOss => ReasoningFormat::ChannelBased,
                            ModelFamily::Phi | ModelFamily::Qwen => ReasoningFormat::ThinkTags,
                            ModelFamily::Granite => ReasoningFormat::ThinkingTags,
                            _ => ReasoningFormat::None,
                        }
                    };

                    // Use conservative defaults for token limits (actual values would come from API)
                    let max_input_tokens = 4096;
                    let max_output_tokens = 4096;

                    // Parameter support flags based on model family
                    let supports_temperature = true;
                    let supports_top_p = true;
                    let supports_reasoning_effort = reasoning && matches!(family, ModelFamily::Phi);

                    // Vision support inferred from model name
                    let vision = id_lower.contains("vision");

                    println!(
                        "  Model: {} | family: {:?} | toolCalling: {} ({:?}) | vision: {} | reasoning: {} ({:?})",
                        id, family, tool_calling, tool_format, vision, reasoning, reasoning_format
                    );

                    ModelInfo {
                        id,
                        family,
                        tool_calling,
                        tool_format,
                        vision,
                        reasoning,
                        reasoning_format,
                        max_input_tokens,
                        max_output_tokens,
                        supports_tool_calling,
                        supports_temperature,
                        supports_top_p,
                        supports_reasoning_effort,
                    }
                })
                .collect();

            // Select model at startup - SIMPLE LOGIC, in this order:
            // 0. the launch override (--model / PLUGABLE_MODEL), if cached and not incompatible
            // 1. selected_model from settings (if cached and not known-incompatible)
            // 2. the default model (qwen3.5-4b) if cached and not known-incompatible
            // 3. the fallback model (phi-4-mini-instruct)
            // NO "first model" fallback - that causes problems!
            if self.model_id.is_none() {
                use std::io::Write;

                println!("\n[FoundryActor] ========== MODEL SELECTION AT STARTUP ==========");
                println!("[FoundryActor] Available models: {:?}", self.available_models);
                let _ = std::io::stdout().flush();

                // Version detection + blocklist pruning already ran above (right after the
                // port was detected), so the version is cached for `is_model_incompatible`.

                // Step 1: Read persisted model from settings
                let persisted_model: Option<String> = if let Some(settings_state) = self.app_handle.try_state::<SettingsState>() {
                    let guard = futures::executor::block_on(settings_state.settings.read());
                    let persisted = guard.selected_model.clone();
                    println!("[FoundryActor] Settings selected_model: {:?}", persisted);
                    let _ = std::io::stdout().flush();
                    persisted
                } else {
                    println!("[FoundryActor] ❌ Could not access SettingsState!");
                    let _ = std::io::stdout().flush();
                    None
                };
                
                // Step 2: the `--model` / PLUGABLE_MODEL launch override (if any) outranks settings.
                // It is applied here, before the first pre-warm, so the launch prompt never runs
                // on (or races with a switch away from) the previously saved model.
                let launch_config = self.app_handle.try_state::<LaunchConfigState>();
                let launch_override_model: Option<String> = launch_config
                    .as_ref()
                    .and_then(|state| state.launch_overrides.model.clone());
                println!("[FoundryActor] Launch override model: {:?}", launch_override_model);

                // Step 3: choose - launch override, settings, the default, then phi-4-mini-instruct
                // ONLY. Cached-ness and the version-keyed incompatibility blocklist gate each.
                let selection = select_startup_model(
                    launch_override_model.as_deref(),
                    persisted_model.as_deref(),
                    &self.available_models,
                    &|model_id| self.is_model_incompatible(model_id),
                );
                let _ = std::io::stdout().flush();

                if let Some(problem) = &selection.launch_override_problem {
                    println!("[FoundryActor] ⚠️  Launch model override not applied: {}", problem);
                    if let Some(state) = &launch_config {
                        if let Ok(mut guard) = state.launch_model_problem.write() {
                            *guard = Some(problem.clone());
                        }
                    }
                    let _ = self.app_handle.emit(
                        "launch-model-override-failed",
                        json!({ "requested": launch_override_model, "message": problem }),
                    );
                    // An unattended reply run would otherwise wait forever for a prompt that will not run.
                    crate::turn_record::fail_run(&self.app_handle, crate::turn_record::TurnOutcome::LaunchModelError, problem);
                }

                let selected = if let Some((model, source)) = selection.selected_model {
                    println!("[FoundryActor] ✅ SELECTED: {} ({})", model, source.label());
                    Some(model)
                } else {
                    // Neither the default nor the fallback is available - don't pick a random model
                    println!("[FoundryActor] ❌ None of the launch override, settings model, {} or phi-4-mini-instruct is available!", DEFAULT_MODEL);
                    println!("[FoundryActor] Available models: {:?}", self.available_models);
                    None
                };
                let _ = std::io::stdout().flush();
                
                println!("[FoundryActor] =================================================\n");
                let _ = std::io::stdout().flush();
                
                if let Some(model) = selected {
                    self.model_id = Some(model.clone());
                    self.transition_to_ready(model.clone());
                    self.emit_model_selected(&model);
                } else {
                    // No model available - transition to error state
                    self.transition_to_error(
                        format!("No compatible model available. Please download {} or {}.", DEFAULT_MODEL, DEFAULT_FALLBACK_MODEL),
                        None,
                    );
                    return true; // Service is up, but no model selected
                }
            }

            println!(
                "FoundryActor: Found {} models via REST API",
                self.available_models.len()
            );
            return true;
        } else {
            println!("Warning: Could not detect Foundry service port.");
        }
        false
    }

    /// Get models via REST API: GET /openai/models
    /// Returns a list of model info objects
    async fn get_models_via_rest(&self, port: u16) -> Vec<FoundryModel> {
        // SDK backend: list cached models via the typed catalog API instead of /openai/models.
        if let Some(sdk) = &self.sdk {
            let gpu_off = crate::engine_health::gpu_off();
            return sdk
                .list_models()
                .await
                .into_iter()
                // With GPU acceleration switched off only CPU variants can load.
                .filter(|m| !gpu_off || m.id.to_lowercase().contains("cpu"))
                .map(|m| FoundryModel { id: m.id, tags: m.tags })
                .collect();
        }

        let url = format!("http://127.0.0.1:{}/openai/models", port);
        println!("FoundryActor: Fetching models via REST API: {}", url);

        match self.http_client.get(&url).send().await {
            Ok(resp) => {
                if resp.status().is_success() {
                    let body_val: Value = match resp.json().await {
                        Ok(v) => v,
                        Err(e) => {
                            println!("FoundryActor: ❌ Failed to parse models response JSON: {:?}", e);
                            println!("FoundryActor: Parse error - is_decode: {}, is_body: {}", e.is_decode(), e.is_body());
                            return Vec::new();
                        }
                    };

                    // Try parsing as array of strings first (legacy format)
                    if let Some(arr) = body_val.as_array() {
                        if arr.get(0).and_then(|v| v.as_str()).is_some() {
                            return arr.iter()
                                .filter_map(|v| v.as_str())
                                .map(|id| FoundryModel { id: id.to_string(), tags: Vec::new() })
                                .collect();
                        }
                        
                        // Try parsing as array of objects (foundry specific)
                        return arr.iter()
                            .filter_map(|v| serde_json::from_value::<FoundryModel>(v.clone()).ok())
                            .collect();
                    }

                    // Try parsing as OpenAI-compatible list: { "data": [...] }
                    if let Ok(resp_obj) = serde_json::from_value::<FoundryModelsResponse>(body_val) {
                        return resp_obj.data;
                    }

                    println!("FoundryActor: Unexpected models response format");
                    Vec::new()
                } else {
                    let status = resp.status();
                    let body = resp.text().await.unwrap_or_default();
                    println!("FoundryActor: ❌ REST API error fetching models - HTTP {}: {}", status, body);
                    println!("FoundryActor: Request URL was: {}", url);
                    Vec::new()
                }
            }
            Err(e) => {
                println!("FoundryActor: ❌ Failed to call REST API for models: {:?}", e);
                println!(
                    "FoundryActor: Request error details - url: {}, is_timeout: {}, is_connect: {}",
                    url, e.is_timeout(), e.is_connect()
                );
                Vec::new()
            }
        }
    }

    /// Try to update connection info with exponential backoff
    /// Returns true if successfully connected and found models
    async fn update_connection_info_with_retry(
        &mut self,
        max_retries: u32,
        initial_delay: Duration,
    ) -> bool {
        let mut delay = initial_delay;

        for attempt in 1..=max_retries {
            println!(
                "FoundryActor: Connection attempt {}/{}",
                attempt, max_retries
            );

            if self.update_connection_info().await {
                println!(
                    "FoundryActor: Successfully connected to Foundry on attempt {}",
                    attempt
                );
                return true;
            }

            if attempt < max_retries {
                println!(
                    "FoundryActor: Attempt {} failed, retrying in {:?}...",
                    attempt, delay
                );
                sleep(delay).await;
                delay = Duration::from_millis((delay.as_millis() as f64 * 1.5) as u64)
                    .min(Duration::from_secs(10));
            }
        }

        println!(
            "FoundryActor: Failed to connect after {} attempts",
            max_retries
        );
        false
    }

    fn emit_model_selected(&self, model: &str) {
        let _ = self.app_handle.emit("model-selected", model.to_string());
    }

    /// The ordered models to try on this machine, from the cached list and the current GPU state.
    fn fallback_plan(&self) -> super::model_chain::Plan {
        use super::model_chain::{plan_chain, Candidate, Device, Inputs};
        let candidates: Vec<Candidate> = self
            .available_models
            .iter()
            .map(|id| Candidate {
                model_id: id.clone(),
                alias: id.split(':').next().unwrap_or(id).to_string(),
                device: Device::from_model_id(id),
                size_mb: 0,
                cached: true,
            })
            .collect();
        let gpu_ready = crate::preflight::assessment_now().state == crate::gpu_assessment::GpuStateKind::Ready;
        let is_blocked = |m: &str| self.is_model_incompatible(m);
        plan_chain(&Inputs {
            candidates: &candidates,
            gpu_ready,
            vram_mb: None,
            ram_mb: None,
            free_disk_mb: None,
            is_blocked: &is_blocked,
            preferred_alias: DEFAULT_MODEL,
            fallback_alias: DEFAULT_FALLBACK_MODEL,
        })
    }

    /// A turn finished normally: the model's crash history no longer counts against it.
    async fn forget_native_crashes(&self, model: &str) {
        if let Some(st) = self.app_handle.try_state::<SettingsState>() {
            let mut guard = st.settings.write().await;
            if guard.native_crash_counts.contains_key(model) {
                crate::run_state::record_clean_turn(&mut guard.native_crash_counts, model);
                let _ = settings::save_settings(&guard).await;
            }
        }
    }

    /// UI-only message shown in the chat. Deliberately NOT sent on the token channel so it is
    /// never persisted as an assistant turn or fed back to a model as history.
    fn emit_chat_notice(&self, level: &str, text: &str) {
        let _ = self
            .app_handle
            .emit("chat-notice", json!({ "level": level, "text": text }));
    }

    /// Emit an event to request fallback to the default model due to errors.
    /// Also DIRECTLY updates and saves settings to ensure the fallback persists across restarts.
    fn emit_model_fallback_required(&self, current_model: &str, error: &str) {
        use std::io::Write;
        
        println!(
            "\n[FoundryActor] ⚠️  MODEL FALLBACK TRIGGERED ⚠️"
        );
        println!(
            "[FoundryActor] Current model: {}", current_model
        );
        println!(
            "[FoundryActor] Fallback model: {}", DEFAULT_FALLBACK_MODEL
        );
        println!(
            "[FoundryActor] Error: {}", error
        );
        let _ = std::io::stdout().flush();
        
        // CRITICAL: Directly update settings to prevent restart loop
        // Don't rely on frontend event handler - do it here in the backend
        let app_handle = self.app_handle.clone();
        // Pick the next model that runs here and is already on disk: the same model on the CPU,
        // then a small one. Only when nothing cached fits does the old fixed fallback (which may
        // need a download) apply.
        let chain = self.fallback_plan();
        let next_step = chain.next_cached_after(current_model).cloned();
        let fallback_model = next_step
            .as_ref()
            .map(|s| s.model_id.clone())
            .unwrap_or_else(|| DEFAULT_FALLBACK_MODEL.to_string());
        crate::app_log::log(
            "model",
            &format!(
                "model '{}' failed ({}); next: {} ({}). Skipped: {:?}",
                current_model,
                error.lines().next().unwrap_or(""),
                fallback_model,
                next_step.as_ref().map(|s| s.why.as_str()).unwrap_or("fixed default, nothing cached fits"),
                chain.skipped
            ),
        );
        let current = current_model.to_string();
        // Nothing cached fits: the fallback needs a download, which the user must approve first.
        // Saving it as the selected model now would make the next start download it anyway.
        let persist_fallback = next_step.is_some();
        
        // Spawn a task to update settings (we can't block here in the actor)
        if persist_fallback { tokio::spawn(async move {
            println!("[FoundryActor] Attempting to persist fallback model to settings...");
            let _ = std::io::stdout().flush();
            
            // Access SettingsState through the app handle
            if let Some(settings_state) = app_handle.try_state::<SettingsState>() {
                let mut guard = settings_state.settings.write().await;
                let old_model = guard.selected_model.clone();
                guard.selected_model = Some(fallback_model.clone());
                
                println!(
                    "[FoundryActor] 📝 Updating settings: selected_model '{}' -> '{}'",
                    old_model.as_deref().unwrap_or("<none>"),
                    fallback_model
                );
                let _ = std::io::stdout().flush();
                
                // Save immediately
                match settings::save_settings(&guard).await {
                    Ok(()) => {
                        println!(
                            "[FoundryActor] ✅ SUCCESS: Fallback model '{}' persisted to settings file!",
                            fallback_model
                        );
                        println!(
                            "[FoundryActor] On next restart, app will use '{}' instead of '{}'",
                            fallback_model, current
                        );
                        let _ = std::io::stdout().flush();
                    }
                    Err(e) => {
                        println!(
                            "[FoundryActor] ❌ FAILED to save settings: {}",
                            e
                        );
                        let _ = std::io::stdout().flush();
                    }
                }
            } else {
                println!(
                    "[FoundryActor] ❌ Could not access SettingsState - fallback not persisted!"
                );
                let _ = std::io::stdout().flush();
            }
        }); }
        
        // Explain why, and offer the same alias's CPU build when it is cached (slower, but works
        // where the GPU build hits a runtime bug). Only for blocklisted models: a transient
        // failure like "endpoint not available" is not fixed by switching to the CPU build.
        let is_blocklisted = self.is_model_incompatible(current_model);
        let reason = self.incompatible_reason_for(current_model).unwrap_or_else(|| {
            friendly_incompatibility_reason(error, &self.current_foundry_version())
        });
        let alternative_model = if is_blocklisted {
            find_cpu_variant_of_same_alias(current_model, &self.available_models, &|candidate| {
                self.is_model_incompatible(candidate)
            })
        } else {
            None
        };

        let fallback_model_for_event = next_step.as_ref().map(|s| s.model_id.clone()).unwrap_or_else(|| DEFAULT_FALLBACK_MODEL.to_string());
        let next_step_device = next_step.as_ref().map(|s| match s.device {
            super::model_chain::Device::Gpu => "gpu",
            super::model_chain::Device::Cpu => "cpu",
        });

        let payload = json!({
            "current_model": current_model,
            "fallback_model": fallback_model_for_event,
            "fallback_device": next_step_device,
            "needs_download": !persist_fallback,
            "error": error,
            "reason": reason,
            "alternative_model": alternative_model
        });
        // When a download is needed, say how big, so the UI can ask before fetching anything.
        match (&self.sdk, persist_fallback) {
            (Some(sdk), false) => {
                let sdk = sdk.clone();
                let app = self.app_handle.clone();
                let fallback = fallback_model_for_event.clone();
                tokio::spawn(async move {
                    let (resolved, size_bytes) = sdk.download_info(&fallback).await;
                    let mut p = payload;
                    p["fallback_resolved_name"] = json!(resolved);
                    p["fallback_size_bytes"] = json!(size_bytes);
                    let _ = app.emit("model-fallback-required", p);
                });
            }
            _ => {
                let _ = self.app_handle.emit("model-fallback-required", payload);
            }
        }
    }

    /// Emit an event when the available models list changes (after download, removal, or reload).
    /// The frontend listens to update the model dropdown in real-time.
    fn emit_available_models_changed(&self, models: &[String]) {
        println!(
            "[FoundryActor] Emitting available-models-changed: {} models",
            models.len()
        );
        let _ = self.app_handle.emit("available-models-changed", models.to_vec());
    }

    /// Logs the content with a diff if it has changed since the last log.
    /// If it's the first log, it logs the full content.
    async fn log_with_diff(
        &self,
        label: &str,
        current_content: &str,
        storage: &Arc<RwLock<Option<String>>>,
    ) {
        let mut last_content_guard = storage.write().await;
        
        match last_content_guard.as_ref() {
            None => {
                // First time logging this content in this execution
                println!(
                    "[{}] --- FIRST LOG BEGIN ---\n{}\n[{}] --- FIRST LOG END ---",
                    label, current_content, label
                );
                *last_content_guard = Some(current_content.to_string());
            }
            Some(last_content) if last_content != current_content => {
                // Content changed, log the diff
                println!("[{}] Content changed! Printing line-based diff:", label);
                
                let diff = TextDiff::from_lines(last_content.as_str(), current_content);
                for change in diff.iter_all_changes() {
                    let sign = match change.tag() {
                        ChangeTag::Delete => "-",
                        ChangeTag::Insert => "+",
                        ChangeTag::Equal => " ",
                    };
                    print!("{}{}", sign, change);
                }
                println!("[{}] --- DIFF END ---", label);
                
                *last_content_guard = Some(current_content.to_string());
            }
            _ => {
                // Content unchanged, skip logging unless verbose
                if crate::is_verbose_logging_enabled() {
                    println!("[{}] Content unchanged ({} chars)", label, current_content.len());
                }
            }
        }
    }

    async fn ensure_service_running(&self) -> std::io::Result<()> {
        // SDK backend: start the embedded web service instead of the CLI service.
        if let Some(sdk) = &self.sdk {
            return sdk
                .ensure_service()
                .await
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e));
        }

        println!("FoundryActor: Checking/Starting Foundry service...");
        // Try to start service via CLI: `foundry service start`
        // We use a timeout to prevent hanging indefinitely
        let foundry_bin = find_foundry_binary();
        let mut cmd = Command::new(&foundry_bin);
        cmd.args(&["service", "start"]).hide_console_window();
        let child = cmd.output();

        let output = match timeout(Duration::from_secs(10), child).await {
            Ok(res) => res?,
            Err(_) => {
                println!("FoundryActor: 'foundry service start' timed out.");
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "foundry service start timed out",
                ));
            }
        };

        if output.status.success() {
            println!("Foundry service start command issued successfully.");
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            println!("Foundry service start command failed: {}", stderr);
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                format!("`foundry service start` exited with {}: {}", output.status, stderr.trim()),
            ));
        }
        Ok(())
    }

    async fn run_foundry_command_with_timeout(
        &self,
        args: &[&str],
        timeout_secs: u64,
        op_desc: &str,
    ) -> std::io::Result<std::process::Output> {
        let foundry_bin = find_foundry_binary();
        println!("FoundryActor: Running `{} {}` ...", foundry_bin, args.join(" "));
        let mut cmd = Command::new(&foundry_bin);
        cmd.args(args).hide_console_window();
        let child = cmd.output();
        match timeout(Duration::from_secs(timeout_secs), child).await {
            Ok(Ok(output)) => Ok(output),
            Ok(Err(e)) => {
                println!(
                    "FoundryActor: Failed to run `foundry {}` during {}: {}",
                    args.join(" "),
                    op_desc,
                    e
                );
                Err(e)
            }
            Err(_) => {
                println!(
                    "FoundryActor: `foundry {}` timed out after {}s during {}",
                    args.join(" "),
                    timeout_secs,
                    op_desc
                );
                Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!(
                        "foundry {} timed out after {} seconds",
                        args.join(" "),
                        timeout_secs
                    ),
                ))
            }
        }
    }

    async fn stop_service_immediately(&self, timeout_secs: u64) -> std::io::Result<()> {
        // Single stop command (CLI does not accept --no-wait/--force)
        let output = self
            .run_foundry_command_with_timeout(&["service", "stop"], timeout_secs, "service stop")
            .await?;

        if output.status.success() {
            println!("Foundry service stop command succeeded.");
            return Ok(());
        }

        let stderr = String::from_utf8_lossy(&output.stderr);
        println!("Foundry service stop command failed: {}", stderr);
        Err(std::io::Error::new(
            std::io::ErrorKind::Other,
            format!("service stop failed: {}", stderr),
        ))
    }

    async fn start_service_after_stop(&self, timeout_secs: u64) -> std::io::Result<()> {
        match self
            .run_foundry_command_with_timeout(&["service", "start"], timeout_secs, "service start")
            .await
        {
            Ok(output) => {
                if output.status.success() {
                    println!("Foundry service start command issued successfully.");
                    Ok(())
                } else {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    println!("Foundry service start command failed: {}", stderr);
                    Err(std::io::Error::new(
                        std::io::ErrorKind::Other,
                        format!("service start failed: {}", stderr),
                    ))
                }
            }
            Err(e) => Err(e),
        }
    }

    async fn restart_service(&mut self) -> std::io::Result<()> {
        // SDK backend: restart the embedded web service.
        if let Some(sdk) = &self.sdk {
            return sdk
                .restart_service()
                .await
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e));
        }

        println!("Restarting Foundry service (stop then start)...");

        let stop_timeout_secs: u64 = 20;
        let start_timeout_secs: u64 = 75;

        // Emit event: stop started
        let _ = self.app_handle.emit(
            "service-restart-started",
            json!({
                "message": "Stopping Foundry service..."
            }),
        );
        let _ = self.app_handle.emit(
            "service-stop-started",
            json!({
                "message": "Stopping Foundry service..."
            }),
        );

        if let Err(e) = self.stop_service_immediately(stop_timeout_secs).await {
            let _ = self.app_handle.emit(
                "service-stop-complete",
                json!({
                    "success": false,
                    "error": format!("Failed to stop service: {}", e)
                }),
            );
            let _ = self.app_handle.emit(
                "service-restart-complete",
                json!({
                    "success": false,
                    "error": format!("Failed to stop service: {}", e)
                }),
            );
            return Err(e);
        }

        let _ = self.app_handle.emit(
            "service-stop-complete",
            json!({
                "success": true,
                "message": "Service stopped"
            }),
        );

        // Emit event: start started
        let _ = self.app_handle.emit(
            "service-start-started",
            json!({
                "message": "Starting Foundry service..."
            }),
        );

        if let Err(e) = self.start_service_after_stop(start_timeout_secs).await {
            let _ = self.app_handle.emit(
                "service-start-complete",
                json!({
                    "success": false,
                    "error": format!("Failed to start service: {}", e)
                }),
            );
            let _ = self.app_handle.emit(
                "service-restart-complete",
                json!({
                    "success": false,
                    "error": format!("Failed to start service: {}", e)
                }),
            );
            return Err(e);
        }

        // Wait for the service to come up and verify connectivity
        println!("Waiting for service to be ready...");
        if !self
            .update_connection_info_with_retry(5, Duration::from_secs(2))
            .await
        {
            let err = "Service start reported success, but endpoint not reachable";
            println!("FoundryActor: {}", err);
            let _ = self.app_handle.emit(
                "service-start-complete",
                json!({
                    "success": false,
                    "error": err
                }),
            );
            let _ = self.app_handle.emit(
                "service-restart-complete",
                json!({
                    "success": false,
                    "error": err
                }),
            );
            return Err(std::io::Error::new(std::io::ErrorKind::Other, err));
        }

        let _ = self.app_handle.emit(
            "service-start-complete",
            json!({
                "success": true,
                "message": "Service started"
            }),
        );

        // Emit overall restart complete
        let _ = self.app_handle.emit(
            "service-restart-complete",
            json!({
                "success": true,
                "message": "Service restarted successfully"
            }),
        );

        Ok(())
    }

    /// Detect port and Execution Providers via `foundry service status`
    ///
    /// Parses output like:
    /// ```text
    /// 🟢 Model management service is running on http://127.0.0.1:54657/openai/status
    /// EP autoregistration status: Successfully downloaded and registered the following EPs: NvTensorRTRTXExecutionProvider, OpenVINOExecutionProvider.
    /// Valid EPs: CPUExecutionProvider, WebGpuExecutionProvider, NvTensorRTRTXExecutionProvider, OpenVINOExecutionProvider, CUDAExecutionProvider
    /// ```
    async fn detect_port_and_eps(&self) -> ServiceStatus {
        // SDK backend: start the embedded service and derive port/EPs from it.
        if let Some(sdk) = &self.sdk {
            let _ = sdk.ensure_service().await;
            let info = sdk.connection_info().await;
            let port = info
                .base_url
                .as_deref()
                .and_then(|u| u.rsplit(':').next())
                .and_then(|p| p.trim_end_matches('/').parse::<u16>().ok());
            return ServiceStatus {
                port,
                registered_eps: info.registered_eps,
                valid_eps: info.valid_eps,
            };
        }

        let foundry_bin = find_foundry_binary();
        println!("FoundryActor: Detecting port and EPs via '{} service status'...", foundry_bin);

        let mut cmd = Command::new(&foundry_bin);
        cmd.args(&["service", "status"]).hide_console_window();
        let child = cmd.output();

        match timeout(Duration::from_secs(5), child).await {
            Ok(Ok(output)) => {
                let stdout = String::from_utf8_lossy(&output.stdout);
                parse_foundry_service_status_output(&stdout)
            }
            Ok(Err(e)) => {
                println!("Failed to run foundry status: {}", e);
                ServiceStatus {
                    port: None,
                    registered_eps: Vec::new(),
                    valid_eps: Vec::new(),
                }
            }
            Err(_) => {
                println!("FoundryActor: 'foundry service status' timed out.");
                ServiceStatus {
                    port: None,
                    registered_eps: Vec::new(),
                    valid_eps: Vec::new(),
                }
            }
        }
    }

    /// Download a model from the Foundry catalog
    /// POST /openai/download with streaming progress
    async fn download_model_impl(
        &self,
        client: &reqwest::Client,
        port: u16,
        model_name: &str,
    ) -> Result<(), String> {
        // Tell the UI which model (and how big) before the first byte moves, so the header can
        // show a real name instead of a generic "Downloading model...".
        // Cancelled while queued behind another download: never start it.
        if super::download_cancel::download_cancels().is_cancelled(model_name) {
            return Err(super::download_cancel::DOWNLOAD_CANCELLED.to_string());
        }
        let (resolved_name, size_bytes) = match &self.sdk {
            Some(sdk) => sdk.download_info(model_name).await,
            None => (model_name.to_string(), None),
        };
        // A full disk is told up front, in plain words, instead of failing part-way through.
        if let Some(cache) = dirs::home_dir().map(|h| h.join(".foundry").join("cache")) {
            crate::download_guard::check_before_download(&resolved_name, size_bytes, &cache)?;
        }
        let _ = self.app_handle.emit(
            "model-download-started",
            // `id` is the name the UI asked for; progress events carry the same name in `file`.
            serde_json::json!({ "id": model_name, "model": resolved_name, "size_bytes": size_bytes }),
        );
        crate::test_state::record(
            crate::test_state::Phase::ModelDownload,
            crate::test_state::status::STARTED,
            &resolved_name,
        );
        // The download runs inside the engine, so all that can be done about a network drop is to call it
        // again after a wait (download_retry.rs); the failing host is named when the engine's error names one.
        let result = super::download_retry::run_with_retries(
            &resolved_name,
            &super::download_retry::BACKOFF,
            || super::download_cancel::download_cancels().is_cancelled(model_name),
            |_attempt| self.download_model_inner(client, port, model_name),
            |notice| {
                println!("FoundryActor: {} ({})", notice.text(), notice.error);
                crate::app_log::log("download", &format!("{} Error: {}", notice.text(), notice.error));
                crate::test_state::record(crate::test_state::Phase::ModelDownload, "retrying", &notice.text());
                self.emit_chat_notice("warning", &notice.text());
            },
        )
        .await;
        match &result {
            Ok(()) => crate::test_state::record(
                crate::test_state::Phase::ModelDownload,
                crate::test_state::status::OK,
                &resolved_name,
            ),
            Err(e) => crate::test_state::record(
                crate::test_state::Phase::ModelDownload,
                crate::test_state::status::FAILED,
                e,
            ),
        }
        result
    }

    async fn download_model_inner(
        &self,
        client: &reqwest::Client,
        port: u16,
        model_name: &str,
    ) -> Result<(), String> {
        // SDK backend: download via the typed model API, forwarding progress to the same
        // `model-download-progress` event the frontend already listens for.
        if let Some(sdk) = &self.sdk {
            let app = self.app_handle.clone();
            let file = model_name.to_string();
            let startup_tx = self.startup_tx.clone();
            let last_reported_percent = std::sync::atomic::AtomicI64::new(-1);
            let progress: super::backend::ProgressSink = Box::new(move |p: f64| {
                let _ = app.emit(
                    "model-download-progress",
                    serde_json::json!({ "file": file, "progress": p }),
                );
                // A moving download is start-up progress: without this the start-up watchdog sees silence and a
                // slow first-run download ends in a red failure (rc18). Once per percent keeps the channel quiet.
                let whole = p.floor() as i64;
                if last_reported_percent.swap(whole, std::sync::atomic::Ordering::Relaxed) != whole {
                    if let Some(tx) = &startup_tx {
                        let _ = tx.try_send(StartupMsg::ReportProgressHeartbeat);
                    }
                }
            });
            let cancel = super::download_cancel::download_cancels().flag(model_name);
            return sdk.download(model_name, progress, cancel).await;
        }

        let url = format!("http://127.0.0.1:{}/openai/download", port);
        println!(
            "FoundryActor: Downloading model {} from {}",
            model_name, url
        );

        // Get model info from the catalog first to build the proper download request
        let catalog_url = format!("http://127.0.0.1:{}/foundry/list", port);
        let catalog_response = client
            .get(&catalog_url)
            .send()
            .await
            .map_err(|e| {
                println!(
                    "FoundryActor: ❌ Failed to fetch catalog for download: {:?}",
                    e
                );
                println!(
                    "FoundryActor: Catalog fetch error details - url: {}, is_timeout: {}, is_connect: {}",
                    catalog_url, e.is_timeout(), e.is_connect()
                );
                format!("Failed to fetch catalog: {:?}", e)
            })?;

        if !catalog_response.status().is_success() {
            let status = catalog_response.status();
            let body = catalog_response.text().await.unwrap_or_default();
            println!(
                "FoundryActor: ❌ Catalog fetch failed - HTTP {}: {}",
                status, body
            );
            println!("FoundryActor: Catalog URL was: {}", catalog_url);
            return Err(format!(
                "Failed to fetch catalog: HTTP {} - {}",
                status, body
            ));
        }

        let catalog: serde_json::Value = catalog_response
            .json()
            .await
            .map_err(|e| {
                println!("FoundryActor: ❌ Failed to parse catalog JSON: {:?}", e);
                format!("Failed to parse catalog: {:?}", e)
            })?;

        println!(
            "FoundryActor: Catalog response type: {}",
            if catalog.is_array() {
                "array"
            } else if catalog.is_object() {
                "object"
            } else {
                "other"
            }
        );

        // Handle both formats:
        // 1. { "models": [...] } - documented format
        // 2. [...] - direct array
        let models: Vec<&serde_json::Value> =
            if let Some(models_array) = catalog.get("models").and_then(|m| m.as_array()) {
                models_array.iter().collect()
            } else if let Some(direct_array) = catalog.as_array() {
                direct_array.iter().collect()
            } else {
                println!("FoundryActor: Catalog structure: {:?}", catalog);
                return Err(
                    "Invalid catalog format: expected 'models' array or direct array".to_string(),
                );
            };

        println!("FoundryActor: Found {} models in catalog", models.len());

        let model_info = models
            .iter()
            .find(|m| {
                let name = m.get("name").and_then(|n| n.as_str()).unwrap_or("");
                let alias = m.get("alias").and_then(|a| a.as_str()).unwrap_or("");
                let display_name = m.get("displayName").and_then(|n| n.as_str()).unwrap_or("");
                name.to_lowercase().contains(&model_name.to_lowercase())
                    || alias.to_lowercase().contains(&model_name.to_lowercase())
                    || display_name
                        .to_lowercase()
                        .contains(&model_name.to_lowercase())
            })
            .ok_or_else(|| {
                format!(
                    "Model '{}' not found in catalog ({} models available)",
                    model_name,
                    models.len()
                )
            })?;

        // Build download request body
        let uri = model_info.get("uri").and_then(|u| u.as_str()).unwrap_or("");
        let name = model_info
            .get("name")
            .and_then(|n| n.as_str())
            .unwrap_or(model_name);

        // Get version - could be string or integer in JSON
        let version: String = model_info
            .get("version")
            .map(|v| {
                if let Some(s) = v.as_str() {
                    s.to_string()
                } else if let Some(n) = v.as_u64() {
                    n.to_string()
                } else {
                    "1".to_string()
                }
            })
            .unwrap_or_else(|| "1".to_string());

        // Build model name with version, avoiding double version suffix
        // Some catalog entries may have the version already in the name (e.g., "Model:5")
        let model_name_with_version = if name.contains(':') {
            // Name already has version, use as-is
            name.to_string()
        } else {
            // Append version
            format!("{}:{}", name, version)
        };

        // Get prompt template if available
        let prompt_template = model_info
            .get("promptTemplate")
            .cloned()
            .unwrap_or(serde_json::json!({}));

        let request_body = serde_json::json!({
            "model": {
                "Uri": uri,
                "ProviderType": "AzureFoundryLocal",
                "Name": model_name_with_version,
                "Publisher": "",
                "PromptTemplate": prompt_template
            },
            "ignorePipeReport": true
        });

        println!("FoundryActor: Download request body: {:?}", request_body);
        use std::io::Write;
        let _ = std::io::stdout().flush();

        // Send download request with streaming response
        println!("FoundryActor: Sending download request to {}...", url);
        let _ = std::io::stdout().flush();

        let response = client
            .post(&url)
            .json(&request_body)
            .timeout(Duration::from_secs(3600)) // 1 hour timeout for large models
            .send()
            .await
            .map_err(|e| {
                println!(
                    "FoundryActor: ❌ Download request failed for {}: {:?}",
                    model_name, e
                );
                println!(
                    "FoundryActor: Download error details - url: {}, is_timeout: {}, is_connect: {}",
                    url, e.is_timeout(), e.is_connect()
                );
                format!("Download request failed: {:?}", e)
            })?;

        println!(
            "FoundryActor: Download response status: {}",
            response.status()
        );
        let _ = std::io::stdout().flush();

        if !response.status().is_success() {
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            return Err(format!("Download failed: HTTP {} - {}", status, text));
        }

        // Read streaming progress - the download happens during this phase
        println!("FoundryActor: Reading download stream...");
        let _ = std::io::stdout().flush();

        let mut buffer = String::new();
        let mut chunk_count = 0u32;
        let mut last_progress_log = std::time::Instant::now();

        // Use bytes_stream for better streaming handling
        let mut stream = response;
        loop {
            // A connection cut mid-download is an error, not the end of the stream: treating it as the
            // end reported a half-downloaded model as complete.
            let chunk = match stream.chunk().await {
                Ok(Some(chunk)) => chunk,
                Ok(None) => break,
                Err(e) => return Err(format!("Download stream was interrupted: {e:?}")),
            };
            chunk_count += 1;
            if let Ok(s) = String::from_utf8(chunk.to_vec()) {
                buffer.push_str(&s);

                // Log periodically to show we're receiving data
                if last_progress_log.elapsed() > Duration::from_secs(5) {
                    println!(
                        "FoundryActor: Received {} chunks, buffer len: {}",
                        chunk_count,
                        buffer.len()
                    );
                    let _ = std::io::stdout().flush();
                    last_progress_log = std::time::Instant::now();
                }

                // Parse progress updates: ("file name", percentage)
                // Look for complete lines
                while let Some(newline_pos) = buffer.find('\n') {
                    let line = buffer[..newline_pos].trim().to_string();
                    buffer = buffer[newline_pos + 1..].to_string();

                    if line.is_empty() {
                        continue;
                    }

                    println!("FoundryActor: Download stream line: {}", line);
                    let _ = std::io::stdout().flush();

                    // Flexible parsing: look for any number followed by % anywhere in the line
                    // This handles formats like:
                    //   "Total 0.043% Downloading v4/model.onnx"
                    //   "0.5% complete"
                    //   "Progress: 50%"
                    //   ("filename", 0.5)  <- legacy format where 0.5 = 50%
                    if let Some(percent_pos) = line.find('%') {
                        // Walk backwards from % to find the number
                        let before_percent = &line[..percent_pos];
                        let number_start = before_percent
                            .rfind(|c: char| !c.is_ascii_digit() && c != '.')
                            .map(|i| i + 1)
                            .unwrap_or(0);
                        let number_str = before_percent[number_start..].trim();

                        if let Ok(progress) = number_str.parse::<f32>() {
                            // Extract filename: anything after % that looks like a path
                            let after_percent = &line[percent_pos + 1..];
                            let filename = after_percent
                                .split_whitespace()
                                .find(|s| s.contains('/') || s.contains('.'))
                                .unwrap_or("")
                                .to_string();

                            println!(
                                "FoundryActor: Download progress: {} - {:.1}%",
                                if filename.is_empty() { "downloading" } else { &filename },
                                progress
                            );
                            let _ = std::io::stdout().flush();

                            // Emit progress event
                            let _ = self.app_handle.emit(
                                "model-download-progress",
                                serde_json::json!({
                                    "file": filename,
                                    "progress": progress
                                }),
                            );
                        }
                    }
                    // Handle legacy tuple format: ("filename", 0.5) where 0.5 means 50%
                    else if line.starts_with('(') && line.ends_with(')') {
                        let inner = &line[1..line.len() - 1];
                        let parts: Vec<&str> = inner.rsplitn(2, ',').collect();
                        if parts.len() == 2 {
                            let progress_str = parts[0].trim();
                            let file_part = parts[1].trim();
                            let filename = file_part.trim_matches('"').to_string();

                            if let Ok(progress) = progress_str.parse::<f32>() {
                                // Legacy format uses 0-1 scale, convert to percentage
                                let progress_percent = progress * 100.0;
                                println!(
                                    "FoundryActor: Download progress: {} - {:.1}%",
                                    filename, progress_percent
                                );
                                let _ = std::io::stdout().flush();

                                let _ = self.app_handle.emit(
                                    "model-download-progress",
                                    serde_json::json!({
                                        "file": filename,
                                        "progress": progress_percent
                                    }),
                                );
                            }
                        }
                    }
                    // Try to parse as JSON response (final status)
                    else if let Ok(json) = serde_json::from_str::<serde_json::Value>(&line) {
                        println!("FoundryActor: Download JSON response: {:?}", json);
                        let _ = std::io::stdout().flush();
                    }
                }
            }
        }

        println!(
            "FoundryActor: Download stream ended. Total chunks: {}, remaining buffer: {}",
            chunk_count,
            buffer.len()
        );
        let _ = std::io::stdout().flush();

        // Check for any remaining content in buffer (final response)
        if !buffer.trim().is_empty() {
            println!("FoundryActor: Final buffer content: {}", buffer.trim());
            let _ = std::io::stdout().flush();

            // Try to parse as JSON
            if let Ok(json) = serde_json::from_str::<serde_json::Value>(&buffer) {
                if let Some(success) = json.get("Success").and_then(|v| v.as_bool()) {
                    if !success {
                        let error_msg = json
                            .get("ErrorMessage")
                            .and_then(|v| v.as_str())
                            .unwrap_or("Unknown error");
                        return Err(format!("Download failed: {}", error_msg));
                    }
                }
            }
        }

        // Note: Frontend should call fetchModels/fetchCachedModels to refresh after download
        println!("FoundryActor: Model download complete: {}", model_name);
        let _ = std::io::stdout().flush();
        Ok(())
    }

    /// Load a model into VRAM
    /// GET /openai/load/{name}
    async fn load_model_impl(
        &self,
        client: &reqwest::Client,
        port: u16,
        model_name: &str,
    ) -> Result<(), String> {
        // SDK backend: load via the typed model API. A Server error is deterministic
        // per (model, runtime) — record it in the version-keyed blocklist and emit fallback,
        // mirroring the CLI/HTTP server-error handling.
        if let Some(sdk) = &self.sdk {
            return match sdk.load(model_name).await {
                Ok(()) => {
                    let _ = self.app_handle.emit(
                        "model-load-complete",
                        serde_json::json!({ "model": model_name, "success": true }),
                    );
                    self.emit_model_selected(model_name);
                    Ok(())
                }
                Err(be) => {
                    let error_msg = be.message().to_string();
                    let _ = self.app_handle.emit(
                        "model-load-complete",
                        serde_json::json!({ "model": model_name, "success": false, "error": error_msg }),
                    );
                    if be.is_server()
                        && !model_name.to_lowercase().contains(DEFAULT_FALLBACK_MODEL)
                    {
                        self.mark_model_incompatible(model_name, &error_msg).await;
                        self.emit_model_fallback_required(model_name, &error_msg);
                    }
                    Err(error_msg)
                }
            };
        }

        // URL encode the model name in case it has special characters
        let encoded_name = urlencoding::encode(model_name);
        let url = format!(
            "http://127.0.0.1:{}/openai/load/{}?ttl=0",
            port, encoded_name
        );
        println!("FoundryActor: Loading model {} from {}", model_name, url);

        let response = client
            .get(&url)
            .timeout(Duration::from_secs(300)) // 5 minute timeout for loading
            .send()
            .await
            .map_err(|e| {
                println!(
                    "FoundryActor: ❌ Load model request failed for {}: {:?}",
                    model_name, e
                );
                println!(
                    "FoundryActor: Load error details - url: {}, is_timeout: {}, is_connect: {}",
                    url, e.is_timeout(), e.is_connect()
                );
                format!("Load request failed: {:?}", e)
            })?;

        if response.status().is_success() {
            println!("FoundryActor: Model loaded successfully: {}", model_name);

            // Emit success event
            let _ = self.app_handle.emit(
                "model-load-complete",
                serde_json::json!({
                    "model": model_name,
                    "success": true
                }),
            );

            // Update current model
            self.emit_model_selected(model_name);

            Ok(())
        } else {
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            let error_msg = format!("HTTP {} - {}", status, text);

            println!(
                "FoundryActor: Failed to load model {}: {}",
                model_name, error_msg
            );

            // Emit failure event
            let _ = self.app_handle.emit(
                "model-load-complete",
                serde_json::json!({
                    "model": model_name,
                    "success": false,
                    "error": error_msg
                }),
            );

            // On 5XX server errors, the model can't be loaded by the installed Foundry
            // runtime (e.g. an unsupported architecture or a config its onnxruntime-genai
            // build can't parse). A load failure is deterministic per model+version, so we
            // record it in the version-keyed blocklist and emit a fallback so the frontend
            // auto-switches to a known-good model. This prevents the user from getting stuck
            // on a broken model. (The phi-4 fallback itself is never blocklisted.)
            if status.is_server_error() && !model_name.to_lowercase().contains(DEFAULT_FALLBACK_MODEL) {
                self.mark_model_incompatible(model_name, &error_msg).await;
                self.emit_model_fallback_required(model_name, &error_msg);
            }

            Err(error_msg)
        }
    }

    /// Get currently loaded models
    /// GET /openai/loadedmodels
    async fn get_loaded_models_impl(&self, client: &reqwest::Client, port: u16) -> Vec<String> {
        if let Some(sdk) = &self.sdk {
            return sdk.list_loaded().await;
        }

        let url = format!("http://127.0.0.1:{}/openai/loadedmodels", port);
        println!("FoundryActor: Getting loaded models from {}", url);

        match client.get(&url).send().await {
            Ok(resp) => {
                if resp.status().is_success() {
                    match resp.json::<Vec<String>>().await {
                        Ok(models) => {
                            println!("FoundryActor: Loaded models: {:?}", models);
                            models
                        }
                        Err(e) => {
                            println!("FoundryActor: ❌ Failed to parse loaded models JSON: {:?}", e);
                            Vec::new()
                        }
                    }
                } else {
                    let status = resp.status();
                    let body = resp.text().await.unwrap_or_default();
                    println!(
                        "FoundryActor: ❌ Get loaded models failed - HTTP {}: {}",
                        status, body
                    );
                    println!("FoundryActor: Request URL was: {}", url);
                    Vec::new()
                }
            }
            Err(e) => {
                println!("FoundryActor: ❌ Get loaded models request failed: {:?}", e);
                println!(
                    "FoundryActor: Request error details - url: {}, is_timeout: {}, is_connect: {}",
                    url, e.is_timeout(), e.is_connect()
                );
                Vec::new()
            }
        }
    }

    /// Get all models from the Foundry catalog
    /// GET /foundry/list
    async fn get_catalog_models_impl(
        &self,
        client: &reqwest::Client,
        port: u16,
    ) -> Vec<CatalogModel> {
        if let Some(sdk) = &self.sdk {
            return sdk.list_catalog().await;
        }

        let url = format!("http://127.0.0.1:{}/foundry/list", port);
        println!("FoundryActor: Getting catalog models from {}", url);

        match client.get(&url).send().await {
            Ok(resp) => {
                if resp.status().is_success() {
                    match resp.json::<Vec<CatalogModel>>().await {
                        Ok(models) => {
                            println!("FoundryActor: Catalog contains {} models", models.len());
                            models
                        }
                        Err(e) => {
                            println!("FoundryActor: ❌ Failed to parse catalog models JSON: {:?}", e);
                            Vec::new()
                        }
                    }
                } else {
                    let status = resp.status();
                    let body = resp.text().await.unwrap_or_default();
                    println!(
                        "FoundryActor: ❌ Get catalog models failed - HTTP {}: {}",
                        status, body
                    );
                    println!("FoundryActor: Request URL was: {}", url);
                    Vec::new()
                }
            }
            Err(e) => {
                println!("FoundryActor: ❌ Get catalog models request failed: {:?}", e);
                println!(
                    "FoundryActor: Request error details - url: {}, is_timeout: {}, is_connect: {}",
                    url, e.is_timeout(), e.is_connect()
                );
                Vec::new()
            }
        }
    }

    /// Unload a model from memory
    /// GET /openai/unload/{name}
    async fn unload_model_impl(
        &self,
        client: &reqwest::Client,
        port: u16,
        model_name: &str,
    ) -> Result<(), String> {
        if let Some(sdk) = &self.sdk {
            return sdk.unload(model_name).await;
        }

        let encoded_name = urlencoding::encode(model_name);
        let url = format!(
            "http://127.0.0.1:{}/openai/unload/{}?force=true",
            port, encoded_name
        );
        println!("FoundryActor: Unloading model {} from {}", model_name, url);

        let response = client
            .get(&url)
            .timeout(Duration::from_secs(60))
            .send()
            .await
            .map_err(|e| {
                println!(
                    "FoundryActor: ❌ Unload model request failed for {}: {:?}",
                    model_name, e
                );
                println!(
                    "FoundryActor: Unload error details - url: {}, is_timeout: {}, is_connect: {}",
                    url, e.is_timeout(), e.is_connect()
                );
                format!("Unload request failed: {:?}", e)
            })?;

        if response.status().is_success() {
            println!("FoundryActor: Model unloaded successfully: {}", model_name);
            Ok(())
        } else {
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            println!(
                "FoundryActor: ❌ Failed to unload model {} - HTTP {}: {}",
                model_name, status, text
            );
            println!("FoundryActor: Unload request URL was: {}", url);
            Err(format!("HTTP {} - {}", status, text))
        }
    }

    /// Get Foundry service status
    /// GET /openai/status
    async fn get_service_status_impl(
        &self,
        client: &reqwest::Client,
        port: u16,
    ) -> Result<FoundryServiceStatus, String> {
        if let Some(sdk) = &self.sdk {
            sdk.ensure_service().await.ok();
            let model_dir_path = dirs::home_dir()
                .map(|h| h.join(".foundry").join("cache").to_string_lossy().to_string())
                .unwrap_or_default();
            return Ok(FoundryServiceStatus {
                endpoints: sdk.base_url().into_iter().collect(),
                model_dir_path,
                is_auto_registration_resolved: true,
            });
        }

        let url = format!("http://127.0.0.1:{}/openai/status", port);
        println!("FoundryActor: Getting service status from {}", url);

        let response = client
            .get(&url)
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .map_err(|e| {
                println!(
                    "FoundryActor: ❌ Service status request failed: {:?} (url: {}, is_timeout: {}, is_connect: {})",
                    e, url, e.is_timeout(), e.is_connect()
                );
                format!("Status request failed: {:?}", e)
            })?;

        if response.status().is_success() {
            response
                .json::<FoundryServiceStatus>()
                .await
                .map_err(|e| {
                    println!("FoundryActor: ❌ Failed to parse service status JSON: {:?}", e);
                    format!("Failed to parse status: {:?}", e)
                })
        } else {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            println!(
                "FoundryActor: ❌ Service status request failed - HTTP {}: {}",
                status, body
            );
            println!("FoundryActor: Status request URL was: {}", url);
            Err(format!("HTTP {} - {}", status, body))
        }
    }

    /// Remove a model from the disk cache using CLI
    /// foundry cache remove --yes <model>
    async fn remove_cached_model_impl(&self, model_name: &str) -> Result<(), String> {
        if let Some(sdk) = &self.sdk {
            return sdk.remove_cached(model_name).await;
        }

        let foundry_bin = find_foundry_binary();
        println!(
            "FoundryActor: Removing model from cache via CLI: {} (using {})",
            model_name, foundry_bin
        );

        let mut cmd = Command::new(&foundry_bin);
        cmd.args(["cache", "remove", "--yes", model_name])
            .hide_console_window();
        let output = cmd
            .output()
            .await
            .map_err(|e| format!("Failed to run {} cache remove: {}", foundry_bin, e))?;

        if output.status.success() {
            println!("FoundryActor: Model removed from cache: {}", model_name);
            Ok(())
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            Err(format!(
                "Failed to remove model: {} {}",
                stdout.trim(),
                stderr.trim()
            ))
        }
    }
}
