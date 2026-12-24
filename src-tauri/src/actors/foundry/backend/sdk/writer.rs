//! Foundry 1.2 has one manager per process and no per-request enable_thinking.
//! Use Qwen's own non-thinking branch in a disposable model view. Never edit
//! the shared cache or put a conversation in a file or process argument.
use crate::protocol::ChatMessage;
use foundry_local_sdk::{FoundryLocalConfig, FoundryLocalManager, LogLevel};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::time::{timeout_at, Instant};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    sync::{mpsc::UnboundedSender, watch},
};

const SWITCH: &str = "--internal-foundry-writer";
const FRAME: &str = "plugable-writer:";
const APP_NAME: &str = "plugable-writing";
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

// CUDA registration on a cold host can consume most of a generation window.
// Only the first transition to generation gets a fresh budget. Ordinary tokens,
// continuations and repeated stage messages must never extend it.
const PHASE_LIMIT: Duration = Duration::from_secs(360);
struct WriterDeadline {
    until: Instant,
    generating: bool,
}

impl WriterDeadline {
    fn new(now: Instant) -> Self {
        Self {
            until: now + PHASE_LIMIT,
            generating: false,
        }
    }

    fn observe(&mut self, stage: &str, now: Instant) {
        if !self.generating && stage == GENERATION_STAGE && now < self.until {
            self.generating = true;
            self.until = now + PHASE_LIMIT;
        }
    }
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
    let mut clock = WriterDeadline::new(Instant::now());
    let receive = async {
        timeout_at(clock.until, input.write_all(&serde_json::to_vec(&request)?)).await??;
        drop(input);
        while let Some(line) = timeout_at(clock.until, lines.next_line()).await?? {
            if Instant::now() >= clock.until {
                return Err("writer phase expired".into());
            }
            // Only allow known stages into diagnostics, never raw child output.
            if let Some(name) = line.strip_prefix("writer-stage:") {
                if let Some(known) = STAGES.iter().find(|&&s| s == name) {
                    stage = *known;
                    clock.observe(stage, Instant::now());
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
        let reason = if Instant::now() >= clock.until {
            "deadline reached"
        } else {
            "stream stopped"
        };
        crate::app_log::log(
            "writer",
            &format!("Stopped during {stage}, {reason}, exit {status}"),
        );
        return Err("writer failed".into());
    }
    result
}

pub fn requested() -> bool {
    std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(SWITCH))
}

const GENERATION_STAGE: &str = "generation";
const STAGES: [&str; 6] = [
    "engine setup",
    "GPU registration",
    "catalog lookup",
    "cache verification",
    "model load",
    GENERATION_STAGE,
];

fn report(stage: usize) {
    println!("writer-stage:{}", STAGES[stage]);
}

fn needs_registration(variant: &str) -> bool {
    variant.to_ascii_lowercase().contains("-gpu")
}

// Core re-verifies about 2.4 GB of cached CUDA files with very small reads. Once
// the model has pushed them out of the disk cache that took over 180 seconds on
// a network disk (12 seconds sequentially), which can use up the setup window.
// Best effort: Core still verifies, downloads and reports errors itself.
fn preload_files(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut buffer = vec![0; 4 * 1024 * 1024];
    let mut total = 0;
    for entry in entries.flatten() {
        // file_type does not follow links, so a junction cannot cause a cycle.
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => total += preload_files(&entry.path()),
            Ok(kind) if kind.is_file() => {
                if let Ok(mut file) = fs::File::open(entry.path()) {
                    while let Ok(read @ 1..) = file.read(&mut buffer) {
                        total += read as u64;
                    }
                }
            }
            _ => {}
        }
    }
    total
}

// Leave room for complex prose within Foundry's single-request deadline.
// The original lower bound is still enforced across all sections.
const SECTION_TOKENS: u32 = 3000;
fn section_prompt(prompt: &str) -> (usize, String) {
    static MINIMUM: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)\b(?:at least|no fewer than|minimum of|minimum:?)\s+([1-9]\d{0,2}(?:,\d{3})+|[1-9]\d*)\s+words\b"
        ).unwrap()
    });
    let mut text = prompt.to_owned();
    let Some(captures) = MINIMUM.captures(prompt) else {
        return (0, text);
    };
    let count = captures.get(1).unwrap();
    let minimum = count
        .as_str()
        .replace(',', "")
        .parse::<usize>()
        .unwrap_or(0);
    let budget = SECTION_TOKENS as usize / 2;
    if minimum > budget {
        text.replace_range(count.range(), &budget.to_string());
    }
    (minimum, text)
}

// The model may conclude too early even on a clean end-of-stream. Continue
// only explicit lower bounds, without executing tools or changing user history.
fn continuation(messages: &[ChatMessage], prose: &str, remaining: usize) -> Vec<ChatMessage> {
    let mut input = messages.to_vec();
    let extra = (remaining.saturating_add(100)).clamp(200, 700);
    for (role, content) in [
        ("assistant", prose.to_owned()),
        ("user", format!("Continue the same work with about {extra} more words of new material in the same voice. If the ending is already complete, add a relevant epilogue or afterword. Start directly with the additional prose. Do not repeat or summarize any of the preceding text."))
    ] {
        input.push(ChatMessage {role:role.into(), content, system_prompt:None, tool_calls:None, tool_call_id:None});
    }
    input
}

fn extension(prose: &str, next: &str) -> Result<String> {
    // Models sometimes append the original ending verbatim after fresh prose.
    // Stop at the first replay instead of counting copied paragraphs as progress.
    let mut seen: std::collections::HashSet<&str> = prose.lines().map(str::trim).collect();
    let mut keep = 0;
    for line in next.split_inclusive('\n') {
        let paragraph = line.trim();
        if !paragraph.is_empty() && !seen.insert(paragraph) {
            break;
        }
        keep += line.len();
    }
    let next = next[..keep].trim();
    if next.is_empty()
        || prose.contains(next)
        || next.contains(prose)
        || ["<think>", "</think>", "Thinking Process:", "<tool_call>"]
            .iter()
            .any(|m| next.contains(m))
    {
        return Err("invalid continuation".into());
    }
    Ok(format!("\n\n{next}"))
}

#[tokio::main]
pub async fn run() -> Result<()> {
    let request: Request = serde_json::from_reader(io::stdin().lock())?;
    report(0);
    let mut config = FoundryLocalConfig::new(APP_NAME)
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
        if let Some(home) = dirs::home_dir() {
            preload_files(&home.join(format!(".{APP_NAME}")).join("ep"));
        }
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
    let mut output = io::stdout();
    let mut prose = String::new();
    let mut remaining_tokens = request.max_tokens;
    let mut input = request.messages.clone();
    let mut minimum = 0;
    if let Some(question) = input.last_mut().filter(|m| m.role == "user") {
        (minimum, question.content) = section_prompt(&question.content);
    }
    for part in 0..=2 {
        let client = model
            .create_chat_client()
            .max_tokens(if part == 0 {
                remaining_tokens.min(SECTION_TOKENS)
            } else {
                remaining_tokens.min(1536)
            })
            .temperature(0.7);
        let mut stream = client
            .complete_streaming_chat(&super::map_messages(&input), None)
            .await?;
        let mut section = String::new();
        let mut detector = crate::repetition_detector::RepetitionDetector::new();
        while let Some(chunk) = stream.next().await {
            remaining_tokens = remaining_tokens.saturating_sub(1);
            if let Some(text) = chunk?
                .choices
                .first()
                .and_then(|c| c.delta.content.as_ref())
            {
                // Continuations are buffered, so the parent cannot see a loop until too late.
                if part != 0 {
                    detector.push(text);
                    if detector.detect_loop().is_some() {
                        return Err("repeated continuation".into());
                    }
                }
                section.push_str(text);
                if part == 0 {
                    writeln!(output, "{FRAME}{}", serde_json::to_string(text)?)?;
                    output.flush()?;
                }
            }
        }
        if part == 0 {
            prose = section;
        } else {
            let delta = extension(&prose, &section)?;
            writeln!(output, "{FRAME}{}", serde_json::to_string(&delta)?)?;
            output.flush()?;
            prose.push_str(&delta);
        }
        let words = prose.split_whitespace().count();
        if words >= minimum {
            break;
        }
        if part == 2 || words == 0 || remaining_tokens < 256 {
            return Err("requested minimum was not reached".into());
        }
        input = continuation(&request.messages, &prose, minimum - words);
    }
    writeln!(output, "{FRAME}null")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cold_gpu_registration_does_not_cut_off_an_active_story() {
        let start = Instant::now();
        let mut clock = WriterDeadline::new(start);
        clock.observe(STAGES[1], start + Duration::from_secs(255));
        assert_eq!(clock.until, start + PHASE_LIMIT);
        let generation = start + Duration::from_secs(300);
        clock.observe(STAGES[5], generation);
        assert_eq!(clock.until, generation + PHASE_LIMIT);
        assert!(start + Duration::from_secs(313 + 206) < clock.until);
        clock.observe(STAGES[1], generation + Duration::from_secs(5));
        clock.observe(STAGES[5], generation + Duration::from_secs(205));
        assert_eq!(clock.until, generation + PHASE_LIMIT);
    }

    #[test]
    fn expired_setup_cannot_be_revived_by_a_late_stage() {
        let start = Instant::now();
        let mut clock = WriterDeadline::new(start);
        clock.observe("unknown", start + Duration::from_secs(5));
        clock.observe(STAGES[5], start + PHASE_LIMIT);
        assert!(!clock.generating);
        assert_eq!(clock.until, start + PHASE_LIMIT);
    }

    #[test]
    fn explicit_minimum_can_extend_a_short_answer_without_replaying_history() {
        let (minimum, brief) = section_prompt("Write at least 2,400 words about boats");
        assert_eq!(minimum, 2400);
        assert_eq!(brief, "Write at least 1500 words about boats");
        let minimum_words = |prompt: &str| match section_prompt(prompt).0 {
            0 => None,
            n => Some(n),
        };
        assert_eq!(minimum_words("Write at least 1,500 words"), Some(1500));
        assert_eq!(minimum_words("No fewer than 1200 words"), Some(1200));
        assert_eq!(minimum_words("At most 1500 words"), None);
        assert_eq!(minimum_words("About 1200 words"), None);
        let prose = "A finished chapter.";
        let input = continuation(&[], prose, 97);
        assert_eq!(input[0].role, "assistant");
        assert_eq!(input[0].content, prose);
        assert_eq!(input[1].role, "user");
        assert_eq!(
            extension(prose, "New material.").unwrap(),
            "\n\nNew material."
        );
        for bad in [prose, "", "<tool_call>oops", "Thinking Process:"] {
            assert!(extension(prose, bad).is_err());
        }
    }

    #[test]
    fn copied_ending_is_excluded_before_word_counting() {
        let original = "Opening.\n\nEnding.";
        for extra in [
            "Afterword.\n\nEnding.\nMore copies.",
            "Afterword.\nAfterword.",
        ] {
            assert_eq!(extension(original, extra).unwrap(), "\n\nAfterword.");
        }
        assert!(extension(original, "Ending.\nMore copies.").is_err());
    }

    #[test]
    fn writer_registers_gpu_components_even_when_the_parent_already_loaded_the_model() {
        assert!(needs_registration("qwen3.5-4b-cuda-gpu:4"));
        assert!(needs_registration("qwen3.5-4b-generic-gpu:4"));
        assert!(!needs_registration("qwen3.5-4b-generic-cpu:3"));
    }

    #[test]
    fn cached_gpu_files_are_read_ahead_in_full_before_registration() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(preload_files(&root.path().join("missing")), 0);
        let nested = root.path().join("cuda-ep/bin");
        fs::create_dir_all(&nested).unwrap();
        fs::File::create(nested.join("provider.dll"))
            .unwrap()
            .set_len(9 * 1024 * 1024 + 7)
            .unwrap();
        fs::write(root.path().join("version.json"), "{}").unwrap();
        assert_eq!(preload_files(root.path()), 9 * 1024 * 1024 + 7 + 2);
        let source = include_str!("writer.rs");
        let preload = source.find("preload_files(&home").unwrap();
        assert!(source.find("report(1);").unwrap() < preload);
        assert!(preload < source.find("run_ladder(").unwrap());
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
