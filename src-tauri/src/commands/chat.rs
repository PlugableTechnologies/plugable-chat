//! Chat and history management Tauri commands.
//!
//! Commands for managing chat sessions, searching history, and controlling
//! the generation lifecycle.
//!
//! Note: The main `chat` command and related functions are defined in lib.rs
//! due to their extensive dependencies on the agentic loop. This module
//! contains the simpler chat-related commands.

use crate::app_state::{ActorHandles, CancellationState, EmbeddingModelState, TurnProgress, TurnTrackerState};
use crate::protocol::{FoundryMsg, VectorMsg};
use std::io::Write;
use tauri::{Emitter, State};
use tokio::sync::oneshot;

/// Which kind of search produced the sidebar results (sent as `sidebar-search-mode`).
#[derive(Debug, Clone, serde::Serialize)]
pub struct SidebarSearchMode {
    /// `"semantic"` or `"keyword"`.
    pub mode: &'static str,
    /// Text for the UI; `None` for semantic search (nothing to explain).
    pub label: Option<&'static str>,
}

pub fn sidebar_search_mode(embedding_ready: bool) -> SidebarSearchMode {
    if embedding_ready {
        SidebarSearchMode { mode: "semantic", label: None }
    } else {
        SidebarSearchMode { mode: "keyword", label: Some(crate::keyword_search::KEYWORD_ONLY_LABEL) }
    }
}

/// Search chat history by semantic similarity, or by keywords while the search model is unavailable
#[tauri::command]
pub async fn search_history(
    query: String,
    handles: State<'_, ActorHandles>,
    embedding_state: State<'_, EmbeddingModelState>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    let embedding_ready = embedding_state.cpu_model.read().await.is_some();
    let mode = sidebar_search_mode(embedding_ready);
    if !embedding_ready {
        let (search_tx, search_rx) = oneshot::channel();
        handles
            .vector_tx
            .send(VectorMsg::SearchChatsByKeyword { query, limit: 10, respond_to: search_tx })
            .await
            .map_err(|e| e.to_string())?;
        let results = search_rx.await.map_err(|_| "Vector actor died")?;
        app_handle.emit("sidebar-search-mode", mode).map_err(|e| e.to_string())?;
        app_handle.emit("sidebar-update", results).map_err(|e| e.to_string())?;
        return Ok(());
    }
    app_handle.emit("sidebar-search-mode", mode).map_err(|e| e.to_string())?;
    // Ask Foundry Actor for embedding (use CPU to avoid evicting LLM from GPU)
    let (emb_tx, emb_rx) = oneshot::channel();
    handles
        .foundry_tx
        .send(FoundryMsg::GetEmbedding {
            text: query,
            use_gpu: false, // CPU model for search during chat
            respond_to: emb_tx,
        })
        .await
        .map_err(|e| e.to_string())?;

    // Wait for embedding
    let embedding = emb_rx.await.map_err(|_| "Foundry actor died")?;

    // Send to Vector Actor
    let (search_tx, search_rx) = oneshot::channel();
    handles
        .vector_tx
        .send(VectorMsg::SearchChatsByEmbedding {
            query_vector: embedding,
            limit: 10,
            respond_to: search_tx,
        })
        .await
        .map_err(|e| e.to_string())?;

    let results = search_rx.await.map_err(|_| "Vector actor died")?;

    app_handle
        .emit("sidebar-update", results)
        .map_err(|e| e.to_string())?;

    Ok(())
}

/// Get all chat summaries for the sidebar
#[tauri::command]
pub async fn get_all_chats(
    handles: State<'_, ActorHandles>,
) -> Result<Vec<crate::protocol::ChatSummary>, String> {
    let (tx, rx) = oneshot::channel();
    handles
        .vector_tx
        .send(VectorMsg::FetchAllChats { respond_to: tx })
        .await
        .map_err(|e| e.to_string())?;
    rx.await.map_err(|_| "Vector actor died".to_string())
}

/// Delete a chat by ID
#[tauri::command]
pub async fn delete_chat(id: String, handles: State<'_, ActorHandles>) -> Result<bool, String> {
    let (tx, rx) = oneshot::channel();
    handles
        .vector_tx
        .send(VectorMsg::DeleteChatById { id, respond_to: tx })
        .await
        .map_err(|e| e.to_string())?;
    rx.await.map_err(|_| "Vector actor died".to_string())
}

/// Load a chat's messages by ID
#[tauri::command]
pub async fn load_chat(
    id: String,
    handles: State<'_, ActorHandles>,
) -> Result<Option<String>, String> {
    let (tx, rx) = oneshot::channel();
    handles
        .vector_tx
        .send(VectorMsg::FetchChatMessages { id, respond_to: tx })
        .await
        .map_err(|e| e.to_string())?;
    rx.await.map_err(|_| "Vector actor died".to_string())
}

/// Update chat title and/or pinned status
#[tauri::command]
pub async fn update_chat(
    id: String,
    title: Option<String>,
    pinned: Option<bool>,
    handles: State<'_, ActorHandles>,
) -> Result<bool, String> {
    let (tx, rx) = oneshot::channel();
    handles
        .vector_tx
        .send(VectorMsg::UpdateChatTitleAndPin {
            id,
            title,
            pinned,
            respond_to: tx,
        })
        .await
        .map_err(|e| e.to_string())?;
    rx.await.map_err(|_| "Vector actor died".to_string())
}

/// Cancel the answer being written. Only one is written at a time, so there is nothing to match: a number kept by
/// the screen never agreed with the one kept here, and every Stop was ignored while the model kept running.
#[tauri::command]
pub async fn cancel_generation(cancellation_state: State<'_, CancellationState>) -> Result<(), String> {
    let stopped = stop_answer(&cancellation_state).await;
    println!("[cancel_generation] Stop pressed; an answer was being written: {stopped}");
    let _ = std::io::stdout().flush();
    Ok(())
}

/// True when an answer was still being written and has now been told to stop.
async fn stop_answer(state: &CancellationState) -> bool {
    match state.cancel_signal.read().await.as_ref() {
        Some(sender) => sender.send(true).is_ok(),
        None => false,
    }
}

/// Get the current turn progress status
#[tauri::command]
pub async fn get_turn_status(
    turn_tracker: State<'_, TurnTrackerState>,
) -> Result<TurnProgress, String> {
    let guard = turn_tracker.progress.read().await;
    Ok(guard.clone())
}

/// Log a message from the frontend to the terminal
#[tauri::command]
pub fn log_to_terminal(message: String) {
    println!("[FRONTEND] {}", message);
}

/// Handle frontend heartbeat for monitoring
#[tauri::command]
pub async fn heartbeat_ping(
    heartbeat_state: State<'_, crate::app_state::HeartbeatState>,
) -> Result<(), String> {
    use std::time::Instant;

    let mut last = heartbeat_state.last_frontend_beat.write().await;
    *last = Some(Instant::now());

    // Clear any previous unresponsive flag so a new gap will log once.
    let mut logged = heartbeat_state.logged_unresponsive.write().await;
    *logged = false;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidebar_search_mode_labels_keyword_fallback_only() {
        assert_eq!(sidebar_search_mode(true).mode, "semantic");
        assert!(sidebar_search_mode(true).label.is_none());
        let kw = sidebar_search_mode(false);
        assert_eq!(kw.mode, "keyword");
        assert_eq!(kw.label, Some("Keyword search only (search model unavailable)"));
    }
}

/// The native dialog keeps the destination under the user's control. The renderer cannot supply a path.
#[tauri::command]
pub async fn export_chat_content(format: String, content: String) -> Result<bool, String> {
    let (label, name) = match format.as_str() {
        "csv" => ("CSV table", "results.csv"),
        "md" => ("Markdown", "conversation.md"),
        _ => return Err("Unsupported export format".into()),
    };
    let Some(file) = rfd::AsyncFileDialog::new()
        .set_file_name(name)
        .add_filter(label, &[format.as_str()])
        .save_file().await else { return Ok(false) };
    if file.path().extension().and_then(|e| e.to_str()) != Some(format.as_str()) {
        return Err(format!("Choose a file ending in .{format}"));
    }
    file.write(content.as_bytes()).await.map_err(|e| e.to_string())?;
    Ok(true)
}

#[cfg(test)]
mod stop_tests {
    use super::*;
    use std::sync::Arc;
    use tokio::sync::{watch, RwLock};

    #[tokio::test]
    async fn stop_reaches_the_answer_being_written_whatever_its_number() {
        let state = CancellationState {
            cancel_signal: Arc::new(RwLock::new(None)),
            current_generation_id: Arc::new(RwLock::new(0)),
        };
        assert!(!stop_answer(&state).await, "nothing is being written yet");
        for number in 1..4 {
            let (tx, rx) = watch::channel(false);
            *state.current_generation_id.write().await = number;
            *state.cancel_signal.write().await = Some(tx);
            assert!(stop_answer(&state).await);
            assert!(*rx.borrow(), "answer {number} was not told to stop");
        }
    }
}
