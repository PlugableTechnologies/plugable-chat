//! Direct Qwen control. Each request has fresh history and shares the loaded model.
//! Only timing and verification results should leave this process.
use foundry_local_sdk::{FoundryLocalConfig, FoundryLocalManager, LogLevel};
use futures::StreamExt;
use std::time::Instant;
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cfg = FoundryLocalConfig::new("generation-check")
        .model_cache_dir(std::env::var("FOUNDRY_MODEL_CACHE")?)
        .library_path(std::env::var("FOUNDRY_LIB_DIR")?)
        .log_level(LogLevel::Warn);
    let m = FoundryLocalManager::create(cfg)?;
    let variant = std::env::var("FOUNDRY_VARIANT")?;
    if variant.contains("-gpu") {
        let missing: Vec<_> = m
            .discover_eps()?
            .into_iter()
            .filter(|ep| !ep.is_registered)
            .map(|ep| ep.name)
            .collect();
        if !missing.is_empty() {
            m.download_and_register_eps_builder()
                .names(missing)
                .run()
                .await?;
        }
    }
    let model = m.catalog().get_model_variant(&variant).await?;
    model.load().await?;
    let mut passed = true;
    let prompts = [
        "Write a very long story, at least 1500 words, about a lighthouse keeper. Do not stop early.",
        "Reply with exactly one word: ready",
    ];
    for (i, q) in prompts.into_iter().enumerate() {
        let msgs = serde_json::from_value::<
            Vec<async_openai::types::chat::ChatCompletionRequestMessage>,
        >(serde_json::json!([
         {"role":"system","content":"You are a helpful AI assistant. Be direct and concise in your responses. When you don't know something, say so rather than guessing. For simple calculations and factual questions, compute directly. Check the result once, then finish. Avoid repeating the question or exploring alternative interpretations. Follow the requested output format exactly."},
         {"role":"user","content":q}
        ]))?;
        let client = model
            .create_chat_client()
            .max_tokens(16384)
            .temperature(0.7);
        let start = Instant::now();
        let mut stream = client.complete_streaming_chat(&msgs, None).await?;
        let mut n = 0;
        let mut first = None;
        let mut text = String::new();
        while let Some(c) = stream.next().await {
            match c {
                Ok(c) => {
                    if first.is_none() {
                        first = Some(Instant::now());
                        println!("first chunk {:?}", start.elapsed());
                    }
                    n += 1;
                    if let Some(t) = c.choices.first().and_then(|x| x.delta.content.as_ref()) {
                        text.push_str(t);
                    }
                    if n % 500 == 0 {
                        println!("chunks={n} elapsed={:?}", start.elapsed())
                    }
                }
                Err(e) => {
                    passed = false;
                    println!("error: {e}");
                    break;
                }
            }
        }
        let answer = match text.split_once("</think>") {
            Some((_, s)) => s.trim(),
            None if text.trim_start().starts_with("Thinking Process:")
                || text.trim_start().starts_with("<think>") =>
            {
                ""
            }
            None => text.trim(),
        };
        let words = answer.split_whitespace().count();
        let ok = if i == 0 {
            words >= 1500
        } else {
            answer.eq_ignore_ascii_case("ready")
        };
        passed &= ok;
        println!("turn={i} chunks={n} elapsed={:?} after_first={:?} closed_think={} answer_words={words} ok={ok}",start.elapsed(),first.map(|t|t.elapsed()),text.contains("</think>"));
    }
    if !passed {
        return Err("Foundry Qwen probe failed".into());
    }
    Ok(())
}
