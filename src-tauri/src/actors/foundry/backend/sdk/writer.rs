//! Foundry 1.2 has one manager per process and no per-request enable_thinking.
//! Use Qwen's own non-thinking branch in a disposable model view. Never edit
//! the shared cache or put a conversation in a file or process argument.
use crate::protocol::ChatMessage;
use foundry_local_sdk::{FoundryLocalConfig, FoundryLocalManager, LogLevel};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    sync::{mpsc::UnboundedSender, watch},
};

const SWITCH: &str = "--internal-foundry-writer";
const FRAME: &str = "plugable-writer:";
pub(super) type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Serialize, Deserialize)]
struct Request {
    cache: PathBuf,
    library: Option<PathBuf>,
    variant: String,
    messages: Vec<ChatMessage>,
    max_tokens: u32,
}

fn private_cache(source: &Path) -> Result<tempfile::TempDir> {
    let publisher = source.ancestors().nth(2).ok_or("missing publisher")?;
    let root = publisher.parent().ok_or("missing cache")?;
    let template = fs::read_to_string(source.join("chat_template.jinja"))?;
    let condition = "if enable_thinking is defined and enable_thinking is false";
    if template.matches(condition).count() != 1 || !template.contains(r"<think>\n\n</think>") {
        return Err("unsupported template".into());
    }
    // Hard-link only immutable weights on the same volume. Mutable metadata
    // and the template belong exclusively to this invocation.
    let dir = tempfile::Builder::new()
        .prefix("plugable-writing-")
        .tempdir_in(root.parent().ok_or("no parent")?)?;
    let view = dir.path().join("models").join(source.strip_prefix(root)?);
    fs::create_dir_all(&view)?;
    for file in fs::read_dir(source)? {
        let file = file?;
        if !file.file_type()?.is_file() {
            return Err("unexpected model layout".into());
        }
        let path = file.path();
        let destination = view.join(file.file_name());
        if file.file_name() == "chat_template.jinja" {
            fs::write(destination, template.replace(condition, "if true"))?;
        } else if file.metadata()?.len() > 16 * 1024 * 1024 {
            fs::hard_link(path, destination)?;
        } else {
            fs::copy(path, destination)?;
        }
    }
    Ok(dir)
}

pub(super) async fn stream(
    source: &Path,
    library: Option<PathBuf>,
    variant: String,
    messages: Vec<ChatMessage>,
    max_tokens: u32,
    sink: UnboundedSender<String>,
    cancel: watch::Receiver<bool>,
) -> Result<()> {
    let dir = private_cache(source)?;
    let request = Request {
        cache: dir.path().join("models"),
        library,
        variant,
        messages,
        max_tokens,
    };
    let mut command = tokio::process::Command::new(std::env::current_exe()?);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let mut child = command
        .arg(SWITCH)
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut input = child.stdin.take().ok_or("missing input")?;
    let mut lines = BufReader::new(child.stdout.take().ok_or("missing output")?).lines();
    let mut stage = "starting worker";
    let receive = async {
        input.write_all(&serde_json::to_vec(&request)?).await?;
        drop(input);
        while let Some(line) = lines.next_line().await? {
            // Only allow known stages into diagnostics, never raw child output.
            if let Some(name) = line.strip_prefix("writer-stage:") {
                if let Some(known) = STAGES.iter().find(|&&s| s == name) {
                    stage = *known;
                }
            }
            if let Some(frame) = line.strip_prefix(FRAME) {
                let token: Option<String> = serde_json::from_str(frame)?;
                match token {
                    None => return Ok(()),
                    Some(text) => sink.send(text).map_err(|_| "receiver closed")?,
                }
            }
        }
        Err("writer exited before completion".into())
    };
    let result: Result<()> = tokio::select! {
        biased;
        _=crate::turn_failure::wait_until_true(cancel)=>Err("stopped".into()),
        _=tokio::time::sleep(Duration::from_secs(360))=>Err("writer timed out".into()),
        value=receive=>value,
    };
    if result.is_err() {
        let _ = child.kill().await;
    }
    let status = match tokio::time::timeout(Duration::from_secs(10), child.wait()).await {
        Ok(status) => status?,
        Err(_) => {
            child.kill().await?;
            return Err("writer shutdown timed out".into());
        }
    };
    if result.is_err() || !status.success() {
        crate::app_log::log("writer", &format!("Stopped during {stage}, exit {status}"));
        return Err("writer failed".into());
    }
    result
}

pub fn requested() -> bool {
    std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(SWITCH))
}

const STAGES: [&str; 6] = [
    "engine setup",
    "GPU registration",
    "catalog lookup",
    "cache verification",
    "model load",
    "generation",
];

fn report(stage: usize) {
    println!("writer-stage:{}", STAGES[stage]);
}

fn needs_registration(variant: &str) -> bool {
    variant.to_ascii_lowercase().contains("-gpu")
}

#[tokio::main]
pub async fn run() -> Result<()> {
    let request: Request = serde_json::from_reader(io::stdin().lock())?;
    report(0);
    let mut config = FoundryLocalConfig::new("plugable-writing")
        .model_cache_dir(request.cache.to_string_lossy().into_owned())
        .log_level(LogLevel::Fatal);
    if let Some(dir) = request.library {
        config = config.library_path(dir.to_string_lossy().into_owned());
    }
    let manager = FoundryLocalManager::create(config)?;
    // Registration belongs to the process, even with cached provider files.
    // Match the main app's registration order before querying the GPU catalog.
    if needs_registration(&request.variant) {
        report(1);
        let missing: Vec<_> = manager
            .discover_eps()?
            .into_iter()
            .filter(|ep| !ep.is_registered)
            .map(|ep| ep.name)
            .collect();
        if !missing.is_empty() {
            super::super::ep_ladder::run_ladder(
                &mut super::probe_engine(manager),
                &missing,
                &std::sync::atomic::AtomicBool::new(false),
            )
            .await;
        }
        if request.variant.contains("-cuda-")
            && !manager
                .discover_eps()?
                .iter()
                .any(|ep| ep.is_registered && ep.name == "CUDAExecutionProvider")
        {
            return Err("CUDA provider unavailable".into());
        }
    }
    report(2);
    let model = manager
        .catalog()
        .get_model_variant(&request.variant)
        .await?;
    report(3);
    if !model
        .path()
        .await?
        .canonicalize()?
        .starts_with(request.cache.canonicalize()?)
    {
        return Err("unexpected cache".into());
    }
    report(4);
    model.load().await?;
    report(5);
    let client = model
        .create_chat_client()
        .max_tokens(request.max_tokens)
        .temperature(0.7);
    let mut stream = client
        .complete_streaming_chat(&super::map_messages(&request.messages), None)
        .await?;
    let mut output = io::stdout();
    while let Some(chunk) = stream.next().await {
        if let Some(text) = chunk?
            .choices
            .first()
            .and_then(|c| c.delta.content.as_ref())
        {
            writeln!(output, "{FRAME}{}", serde_json::to_string(text)?)?;
            output.flush()?;
        }
    }
    writeln!(output, "{FRAME}null")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn writer_registers_gpu_components_even_when_the_parent_already_loaded_the_model() {
        assert!(needs_registration("qwen3.5-4b-cuda-gpu:4"));
        assert!(needs_registration("qwen3.5-4b-generic-gpu:4"));
        assert!(!needs_registration("qwen3.5-4b-generic-cpu:3"));
    }

    #[test]
    fn only_private_template_changes_and_view_is_disposable() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("models/Microsoft/qwen/v4");
        fs::create_dir_all(&source).unwrap();
        let template = r"{%- if enable_thinking is defined and enable_thinking is false %}{{- '<think>\n\n</think>\n\n' }}{%- endif %}";
        let original = source.join("chat_template.jinja");
        fs::write(&original, template).unwrap();
        fs::write(source.join("config.json"), "{}").unwrap();
        let weights = source.join("text.onnx.data");
        fs::File::create(&weights)
            .unwrap()
            .set_len(17 * 1024 * 1024)
            .unwrap();
        let dir = private_cache(&source).unwrap();
        let view = dir.path().join("models/Microsoft/qwen/v4");
        assert!(fs::read_to_string(view.join("chat_template.jinja"))
            .unwrap()
            .contains("if true"));
        assert_eq!(fs::read_to_string(&original).unwrap(), template);
        assert_eq!(fs::read_to_string(view.join("config.json")).unwrap(), "{}");
        assert_eq!(
            fs::metadata(view.join("text.onnx.data")).unwrap().len(),
            17 * 1024 * 1024
        );
        drop(dir);
        assert!(!view.exists());
        assert!(weights.exists());
        fs::write(&original, "unknown template").unwrap();
        assert!(private_cache(&source).is_err());
        assert_eq!(fs::read_to_string(&original).unwrap(), "unknown template");
    }
}
