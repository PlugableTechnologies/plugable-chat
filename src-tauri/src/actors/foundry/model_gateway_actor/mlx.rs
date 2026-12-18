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

    async fn start() -> Result<Self, String> {
        let path = weights()?;
        if !path.join("model.safetensors").is_file() {
            return Err("Install the Qwen 3.5 4B MLX snapshot before starting this model.".into());
        }
        let mut child = Command::new(helper().ok_or("Missing bundled MLX worker")?)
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
        Ok(worker)
    }

    async fn stream(
        &mut self,
        messages: &[ChatMessage],
        sql: bool,
        tools: Option<Vec<crate::protocol::OpenAITool>>,
        output: &mpsc::UnboundedSender<String>,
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
            let text = event["token"].as_str().ok_or("Invalid MLX event")?;
            output.send(text.to_string()).map_err(|_| "Chat closed")?;
        }
    }
}

impl ModelGatewayActor {
    pub(super) async fn start_mlx(&mut self, worker: &mut Option<Worker>) -> Result<(), String> {
        *worker = None;
        let id = crate::local_answers::MODEL.to_string();
        let next = Worker::start()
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
                let result = tokio::select! {
                    _=stream_cancel_rx.wait_for(|stop|*stop)=>{ *worker=None;return; }
                    result=timeout(Duration::from_secs(165),worker.as_mut().unwrap().stream(&chat_history_messages,mlx_sql,if native_tool_calling_enabled && !mlx_sql { native_tool_specs } else { None },&respond_to))=>result.unwrap_or_else(|_|Err("MLX timed out. Try a shorter prompt.".into()))
                };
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
