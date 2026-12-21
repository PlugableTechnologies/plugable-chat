use super::*;
use crate::protocol::ChatMessage;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdout};

fn helper() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    if !dir.ends_with("Contents/MacOS") {
        return None;
    }
    Some(dir.join("PlugableMLX"))
}

pub(super) fn selected(app: &AppHandle) -> bool {
    let choice = app
        .try_state::<LaunchConfigState>()
        .and_then(|s| s.launch_overrides.model.clone());
    match choice.as_deref() {
        Some(id) => id == crate::local_answers::MODEL,
        None => helper().is_some_and(|p| p.is_file()),
    }
}

fn weights() -> Result<PathBuf, String> {
    Ok(dirs::home_dir()
        .ok_or("Missing home directory")?
        .join("Library/Application Support/Plugable Chat/Models/Qwen3.5-4B-4bit"))
}

// Timings survive a cancelled future. Never log message text or worker-supplied strings.
struct InferenceProgress {
    started: std::time::Instant,
    phase: &'static str,
    last_ms: u128,
    first_ms: Option<u128>,
}

impl InferenceProgress {
    fn new() -> Self {
        Self {
            started: std::time::Instant::now(),
            phase: "submit",
            last_ms: 0,
            first_ms: None,
        }
    }

    fn phase(&mut self, name: &str) -> Result<(), String> {
        self.phase = match name {
            "prepare" => "prepare",
            "prefill" => "prefill",
            "decode" => "decode",
            _ => return Err("Unexpected MLX progress event".into()),
        };
        self.last_ms = self.started.elapsed().as_millis();
        Ok(())
    }

    fn token(&mut self) {
        self.phase = "stream";
        self.last_ms = self.started.elapsed().as_millis();
        self.first_ms.get_or_insert(self.last_ms);
    }

    fn record(&self) {
        crate::app_log::log(
            "mlx",
            &format!(
                "phase={} elapsed_ms={} first_output_ms={:?} last_progress_ms={}",
                self.phase,
                self.started.elapsed().as_millis(),
                self.first_ms,
                self.last_ms
            ),
        );
    }
}

pub(super) struct Worker {
    child: Child,
    lines: Lines<BufReader<ChildStdout>>,
}

impl Worker {
    async fn read(&mut self) -> Result<Value, String> {
        let line = self
            .lines
            .next_line()
            .await
            .ok()
            .flatten()
            .ok_or("MLX stopped. Restart the model and try again.")?;
        let event: Value = serde_json::from_str(&line).map_err(|_| "Invalid MLX response")?;
        if let Some(error) = event["error"].as_str() {
            return Err(error.to_owned());
        }
        Ok(event)
    }

    async fn start(gateway: &ModelGatewayActor) -> Result<Self, String> {
        let path = weights()?;
        let executable = helper()
            .filter(|p| p.is_file())
            .ok_or("Missing bundled MLX worker")?;
        gateway.ensure_snapshot(&path).await?;
        let started = std::time::Instant::now();
        let mut child = Command::new(executable)
            .arg(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| "Cannot start the MLX worker. Reinstall the Mac application.")?;
        let lines = BufReader::new(child.stdout.take().ok_or("MLX stream unavailable")?).lines();
        let mut worker = Self { child, lines };
        let ready = timeout(Duration::from_secs(90), worker.read())
            .await
            .map_err(|_| "MLX startup timed out")??;
        if ready["ready"] != crate::local_answers::MODEL {
            return Err("Unexpected MLX model".into());
        }
        crate::app_log::log(
            "mlx",
            &format!("worker_ready_ms={}", started.elapsed().as_millis()),
        );
        Ok(worker)
    }

    async fn stream(
        &mut self,
        messages: &[ChatMessage],
        sql: bool,
        tools: Option<Vec<crate::protocol::OpenAITool>>,
        output: &mpsc::UnboundedSender<String>,
        progress: &mut InferenceProgress,
    ) -> Result<(), String> {
        let mut payload = serde_json::to_vec(&json!({"messages":messages,"sql":sql,"tools":tools}))
            .map_err(|_| "Invalid input")?;
        payload.push(b'\n');
        self.child
            .stdin
            .as_mut()
            .ok_or("MLX stream closed")?
            .write_all(&payload)
            .await
            .map_err(|_| "MLX worker stopped")?;
        loop {
            let event = self.read().await?;
            if event["done"] == "true" {
                return Ok(());
            }
            if let Some(phase) = event["phase"].as_str() {
                progress.phase(phase)?;
                continue;
            }
            progress.token();
            let text = event["token"].as_str().ok_or("Invalid MLX event")?;
            output.send(text.to_string()).map_err(|_| "Chat closed")?;
        }
    }
}

const SNAPSHOT: &str = include_str!("../../../../../mac-mlx/snapshot.sha256");
const REPO: &str = "https://huggingface.co/mlx-community/Qwen3.5-4B-4bit/resolve/0e7ffd5c629ef7719d4cbc04069232580bfa9d9c";

impl ModelGatewayActor {
    // The DMG cannot carry the 3 GB snapshot. Reuse the resumable, hash-checking
    // downloader and never hand an incomplete model to Swift.
    async fn ensure_snapshot(&self, folder: &std::path::Path) -> Result<(), String> {
        use crate::toolbox_install::{
            download_verified_with_policy, sha256_hex_of_file, DownloadPolicy,
        };
        const ID: &str = crate::local_answers::MODEL;
        const SIZE: u64 = 3_061_127_002;
        tokio::fs::create_dir_all(folder)
            .await
            .map_err(|_| "Cannot create the Qwen model folder.")?;
        let mut started = false;
        for line in SNAPSHOT.lines() {
            let (digest, file) = line
                .split_once("  ")
                .ok_or("Invalid bundled model manifest")?;
            let dest = folder.join(file);
            if dest.is_file() && sha256_hex_of_file(&dest).await.as_deref() == Ok(digest) {
                continue;
            }
            if !started {
                crate::download_guard::check_before_download(ID, Some(SIZE), folder)?;
                let _ = self.app_handle.emit(
                    "model-download-started",
                    json!({"id":ID,"model":"Qwen 3.5 4B (MLX)","size_bytes":SIZE}),
                );
                started = true;
            }
            let mut last = None;
            let url = format!("{REPO}/{file}");
            download_verified_with_policy(&url, digest, &dest, &DownloadPolicy::default(), false,
                |received, total| {
                    let percent = received.saturating_mul(100) / total.max(1);
                    if last != Some(percent) {
                        last = Some(percent);
                        if let Some(tx) = &self.startup_tx {
                            let _ = tx.try_send(StartupMsg::ReportProgressHeartbeat);
                        }
                        if file == "model.safetensors" {
                            let _ = self.app_handle.emit("model-download-progress",
                                json!({"file":ID,"progress":percent.min(99)}));
                        }
                    }
                }).await.map_err(|_| format!("Could not download or verify Qwen file {file}. Check your connection and disk space, then retry."))?;
        }
        if started {
            let _ = self
                .app_handle
                .emit("model-download-progress", json!({"file":ID,"progress":100}));
        }
        Ok(())
    }

    pub(super) async fn start_mlx(&mut self, worker: &mut Option<Worker>) -> Result<(), String> {
        *worker = None;
        let id = crate::local_answers::MODEL.to_string();
        let next = Worker::start(self)
            .await
            .inspect_err(|e| self.transition_to_error(e.clone(), Some(id.clone())))?;
        *worker = Some(next);
        self.available_models = vec![id.clone()];
        self.model_info = vec![ModelInfo {
            id: id.clone(),
            family: ModelFamily::Qwen,
            tool_calling: true,
            tool_format: ToolFormat::Hermes,
            vision: false,
            reasoning: true,
            reasoning_format: ReasoningFormat::ThinkTags,
            max_input_tokens: 16384,
            max_output_tokens: 4096,
            supports_tool_calling: true,
            supports_temperature: false,
            supports_top_p: false,
            supports_reasoning_effort: false,
        }];
        self.transition_to_ready(id);
        Ok(())
    }
    pub(super) async fn mlx_message(&mut self, msg: FoundryMsg, worker: &mut Option<Worker>) {
        let id = crate::local_answers::MODEL;
        match msg {
            FoundryMsg::Chat {
                model,
                chat_history_messages,
                respond_to,
                mut stream_cancel_rx,
                mlx_sql,
                native_tool_specs,
                native_tool_calling_enabled,
                ..
            } => {
                if model != id {
                    crate::turn_failure::note_engine_error("Select the installed MLX model.");
                    return;
                }
                if worker.is_none() {
                    if let Err(e) = self.start_mlx(worker).await {
                        crate::turn_failure::note_engine_error(&e);
                        return;
                    }
                }
                // Cancelling drops the whole process. No stale tokens can cross into a later turn.
                let mut progress = InferenceProgress::new();
                let tools = if native_tool_calling_enabled && !mlx_sql {
                    native_tool_specs
                } else {
                    None
                };
                let result = tokio::select! {
                    _ = stream_cancel_rx.wait_for(|stop| *stop) => {
                        *worker = None;
                        return;
                    }
                    result = timeout(Duration::from_secs(165), worker.as_mut().unwrap().stream(
                        &chat_history_messages, mlx_sql, tools, &respond_to, &mut progress
                    )) => result.unwrap_or_else(|_| Err(
                        "The local model timed out. Close other memory-intensive apps or try a shorter prompt.".into()
                    )),
                };
                progress.record();
                if let Err(e) = result {
                    *worker = None;
                    crate::turn_failure::note_engine_error(&e);
                }
            }
            FoundryMsg::GetModels { respond_to } => {
                let _ = respond_to.send(self.available_models.clone());
            }
            FoundryMsg::GetModelInfo { respond_to } => {
                let _ = respond_to.send(self.model_info.clone());
            }
            FoundryMsg::GetLoadedModels { respond_to } => {
                let _ = respond_to.send(if worker.is_some() {
                    vec![id.into()]
                } else {
                    vec![]
                });
            }
            FoundryMsg::GetCatalogModels { respond_to } => {
                let _ = respond_to.send(vec![]);
            }
            FoundryMsg::RefreshConnectionInfo { respond_to } => {
                let _ = respond_to.send(worker.is_some());
            }
            FoundryMsg::SetModel {
                model_id,
                respond_to,
            } => {
                let _ = respond_to.send(model_id == id);
            }
            FoundryMsg::Reload { respond_to } => {
                let _ = respond_to.send(self.start_mlx(worker).await);
            }
            FoundryMsg::LoadModel {
                model_name,
                respond_to,
            } => {
                let _ = respond_to.send(if model_name != id {
                    Err("Model unavailable".into())
                } else if worker.is_none() {
                    self.start_mlx(worker).await
                } else {
                    Ok(())
                });
            }
            FoundryMsg::UnloadCurrentLlm { respond_to } => {
                let _ = respond_to.send(Ok(worker.take().map(|_| id.to_owned())));
            }
            FoundryMsg::UnloadModel { respond_to, .. } => {
                *worker = None;
                let _ = respond_to.send(Ok(()));
            }
            FoundryMsg::RewarmCurrentModel { respond_to } => {
                if worker.is_none() {
                    let _ = self.start_mlx(worker).await;
                }
                let _ = respond_to.send(());
            }
            FoundryMsg::GetServiceStatus { respond_to } => {
                let _ = respond_to.send(weights().map(|p| FoundryServiceStatus {
                    endpoints: vec![],
                    model_dir_path: p.display().to_string(),
                    is_auto_registration_resolved: true,
                }));
            }
            FoundryMsg::DownloadModel { respond_to, .. }
            | FoundryMsg::RemoveCachedModel { respond_to, .. } => {
                let _ = respond_to.send(Err(
                    "Foundry catalog management is unavailable in MLX mode.".into(),
                ));
            }
            _ => unreachable!("shared state and embedding requests stay in the gateway"),
        }
    }
}

#[cfg(test)]
mod progress_tests {
    use super::*;

    #[test]
    fn phases_never_count_as_output_or_accept_arbitrary_diagnostic_text() {
        let mut p = InferenceProgress::new();
        for phase in ["prepare", "prefill", "decode"] {
            p.phase(phase).unwrap();
            assert_eq!(p.phase, phase);
            assert!(p.first_ms.is_none());
        }
        assert!(p.phase("arbitrary request content").is_err());
        assert_eq!(p.phase, "decode");
        p.token();
        let first = p.first_ms.unwrap();
        p.token();
        assert_eq!(p.first_ms, Some(first));
        assert_eq!(p.phase, "stream");
        assert!(p.last_ms >= first);
    }
}
