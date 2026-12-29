//! How a turn ends when the network drops, or the engine reports an error, in the middle of it.
//!
//! A network outage interrupts remote work only. Local inference, files and stdio tools
//! do not depend on a successful Internet probe. Never replay a tool with unknown outcome.

use std::future::Future;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::json;

use crate::protocol::{ChatMessage, OpenAIToolCall};
use crate::settings::Transport;

/// Consecutive failed probes before a drop is believed: one lost packet is not a dropped network.
pub const DROP_CONFIRMATIONS: u32 = 2;
pub const CHECK_EVERY: Duration = Duration::from_secs(3);

/// What a tool that was cut short reports to the model and the transcript.
pub const INTERRUPTED_TOOL_RESULT: &str =
    "Interrupted: the network connection was lost before this tool finished. Whether it completed is not known.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectivityEvent {
    Dropped,
    Restored,
}

/// Turns raw probe results into drop and restore events. A machine that starts a turn with no
/// network never produces a drop (a local model does not need one), so a restricted office network
/// does not end every turn.
#[derive(Debug, Clone)]
pub struct ConnectivityTracker {
    online: bool,
    failed_in_a_row: u32,
    dropped: bool,
}

impl ConnectivityTracker {
    pub fn new(online_at_start: bool) -> Self {
        Self { online: online_at_start, failed_in_a_row: 0, dropped: false }
    }

    pub fn observe(&mut self, probe_ok: bool) -> Option<ConnectivityEvent> {
        if probe_ok {
            self.failed_in_a_row = 0;
            self.online = true;
            if self.dropped {
                self.dropped = false;
                return Some(ConnectivityEvent::Restored);
            }
            return None;
        }
        if !self.online || self.dropped {
            return None;
        }
        self.failed_in_a_row += 1;
        if self.failed_in_a_row >= DROP_CONFIRMATIONS {
            self.dropped = true;
            return Some(ConnectivityEvent::Dropped);
        }
        None
    }
}

/// Returns when a drop is confirmed. Never returns on a machine that was offline to begin with.
pub async fn wait_for_drop<P, Fut>(mut probe: P, every: Duration)
where
    P: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let mut tracker = ConnectivityTracker::new(probe().await);
    loop {
        tokio::time::sleep(every).await;
        if tracker.observe(probe().await) == Some(ConnectivityEvent::Dropped) {
            return;
        }
    }
}

/// Keep the probe scoped to the operation. Local work must not even poll it.
pub async fn run_with_connectivity<T>(
    remote: bool,
    work: impl Future<Output = T>,
    disconnected: impl Future<Output = ()>,
) -> Option<T> {
    if !remote {
        return Some(work.await);
    }
    tokio::select! {
        biased;
        result = work => Some(result),
        _ = disconnected => None,
    }
}

/// Closing the control channel is not a request to cancel.
pub async fn wait_until_true(mut rx: tokio::sync::watch::Receiver<bool>) {
    while !*rx.borrow_and_update() {
        if rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Only a server reached over the network can be cut off by a drop; a local process keeps working.
pub fn tool_needs_network(transport: &Transport) -> bool {
    matches!(transport, Transport::Http { .. })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnFailureKind {
    NetworkDropped,
    EngineError,
    EmptyAnswer { used_tools: bool },
    /// The app ended the turn for a reason that is not an engine fault; the detail is the whole message.
    AnswerStopped { used_tools: bool },
    /// A tool called straight from the model drop-down (no model involved) failed or timed out.
    ToolError,
}

impl TurnFailureKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NetworkDropped => "network_dropped",
            Self::EngineError => "engine_error",
            Self::EmptyAnswer { .. } => "empty_answer",
            Self::AnswerStopped { .. } => "answer_stopped",
            Self::ToolError => "tool_error",
        }
    }

    /// The `chat-error` event: the text for the screen, and which buttons fit.
    pub fn event_payload(self, detail: &str) -> serde_json::Value {
        let (error, offer_repair) = match self {
            Self::NetworkDropped => (
                "The connection dropped during a tool call. Your chat is saved. Check whether the action completed before trying again.".to_string(),
                false,
            ),
            Self::EmptyAnswer { used_tools } => (
                if used_tools {
                    "The model gave no final answer. Check the tool results before repeating any actions.".to_string()
                } else {
                    "The model gave no answer. Retry your question or select another model.".to_string()
                },
                false,
            ),
            Self::EngineError => (
                format!("The model engine reported an error and this answer was stopped. Everything written so far is saved. {detail}"),
                true,
            ),
            Self::AnswerStopped { .. } => (detail.to_string(), false),
            Self::ToolError => (
                format!("The tool did not give an answer, so this turn failed. Your message is saved. {detail} Press Retry to send it again."),
                false,
            ),
        };
        json!({ "error": error.trim(), "kind": self.as_str(), "retryable": !matches!(self, Self::NetworkDropped | Self::EmptyAnswer { used_tools: true } | Self::AnswerStopped { used_tools: true }), "offerRepair": offer_repair })
    }
}

// The gateway sets this when the engine returns an error for a stream; the loop reads it when that
// stream's channel closes. One chat turn runs at a time (the engine allows one GPU request), so a
// single slot cannot mix two turns up.
static ENGINE_ERROR: Mutex<Option<String>> = Mutex::new(None);

pub fn note_engine_error(message: &str) {
    if let Ok(mut slot) = ENGINE_ERROR.lock() {
        *slot = Some(message.to_string());
    }
}

pub fn clear_engine_error() {
    if let Ok(mut slot) = ENGINE_ERROR.lock() {
        *slot = None;
    }
}

/// Set while a request waits for an abandoned answer to finish. The Foundry SDK has no cancel, so a
/// stopped answer keeps the engine until it ends by itself; without a word on screen that looks like a hang.
pub static WAITING_FOR_PREVIOUS_ANSWER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub const PREVIOUS_ANSWER_STILL_RUNNING: &str =
    "The previous answer has not stopped yet, so your question was not sent. Retry in a minute. If this message comes back, restart Plugable Chat.";

/// The kind of an error the engine layer reported: waiting for the engine is not a fault in it.
pub fn engine_failure_kind(error: &str, used_tools: bool) -> TurnFailureKind {
    if error.contains(PREVIOUS_ANSWER_STILL_RUNNING) {
        TurnFailureKind::AnswerStopped { used_tools }
    } else {
        TurnFailureKind::EngineError
    }
}

/// What the model wrote before it began to repeat itself, so the repeats are not saved and shown to
/// the next model as an example to follow.
///
/// Spaces and capitals are ignored, as they are when the repeat is detected.
pub fn before_repetition(text: &str, pattern: &str) -> String {
    let normal = |s: &str| -> Vec<(char, usize)> {
        s.char_indices()
            .filter(|(_, c)| !c.is_whitespace())
            .flat_map(|(i, c)| c.to_lowercase().map(move |lower| (lower, i + c.len_utf8())))
            .collect()
    };
    let (letters, unit) = (normal(text), normal(pattern));
    let size = unit.len();
    let is_unit = |end: usize| end >= size && letters[end - size..end].iter().zip(&unit).all(|(a, b)| a.0 == b.0);
    // The reply can end part-way through a repeat.
    let last = (size..=letters.len()).rev().find(|&end| size > 0 && is_unit(end));
    let Some(mut first) = last else { return text.trim_end().to_string() };
    let mut copies = 1;
    while first >= size && is_unit(first - size) {
        first -= size;
        copies += 1;
    }
    if copies < 2 { return text.trim_end().to_string(); }
    text[..letters[first - 1].1].to_string()
}

pub fn take_engine_error() -> Option<String> {
    ENGINE_ERROR.lock().ok().and_then(|mut slot| slot.take())
}

/// What is worth keeping of a reply that was cut off: the words, without a half-written tool call
/// (which the model would otherwise be shown next turn as if it had finished).
pub fn salvage_partial_reply(text: &str) -> String {
    let open = text.rfind("<tool_call>");
    let closed = text.rfind("</tool_call>");
    let kept = match (open, closed) {
        (Some(o), Some(c)) if c > o => text,
        (Some(o), _) => &text[..o],
        _ => text,
    };
    kept.trim().to_string()
}

/// Native tool calls need a tool message per call id or the next request is rejected. Adds the
/// missing ones, saying the call was interrupted, so a turn cut short still leaves a valid transcript.
pub fn close_dangling_tool_calls(history: &mut Vec<ChatMessage>) {
    let Some(idx) = history.iter().rposition(|m| m.role == "assistant" && m.tool_calls.is_some()) else {
        return;
    };
    let calls: Vec<OpenAIToolCall> = history[idx].tool_calls.clone().unwrap_or_default();
    let answered: Vec<String> = history[idx + 1..]
        .iter()
        .filter(|m| m.role == "tool")
        .filter_map(|m| m.tool_call_id.clone())
        .collect();
    for call in calls.iter().filter(|c| !answered.contains(&c.id)) {
        history.push(crate::message_builders::create_native_tool_result_message(&call.id, INTERRUPTED_TOOL_RESULT));
    }
}

/// `history` as it should be saved after a turn failed: a valid tool pairing, and the partial
/// reply (if any) as the last assistant message. A failed turn never gets a made-up reply.
pub fn history_after_failed_turn(history: &[ChatMessage], partial_reply: &str) -> Vec<ChatMessage> {
    let mut out = history.to_vec();
    close_dangling_tool_calls(&mut out);
    let kept = salvage_partial_reply(crate::agentic_loop::answer_after_reasoning(partial_reply));
    // A call the model finished writing but the drop kept from running would sit in the saved chat
    // with nothing after it (and a reload shows it as raw text); answer it like any interrupted call.
    let ends_in_unanswered_call = kept.ends_with("</tool_call>");
    if !kept.is_empty() {
        out.push(ChatMessage { role: "assistant".to_string(), content: kept, system_prompt: None, tool_calls: None, tool_call_id: None });
    }
    if ends_in_unanswered_call {
        out.push(ChatMessage {
            role: "user".to_string(),
            content: format!("<tool_response error=\"true\">\n{INTERRUPTED_TOOL_RESULT}\n</tool_response>"),
            system_prompt: None,
            tool_calls: None,
            tool_call_id: None,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_turn_discards_reasoning_and_keeps_visible_partial_text() {
        assert!(history_after_failed_turn(&[], "Thinking Process: unfinished").is_empty());
        let kept = history_after_failed_turn(&[], "<think>draft</think>First part");
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].content, "First part");
    }

    #[test]
    fn empty_answer_only_offers_retry_before_tools_run() {
        for used_tools in [false, true] {
            let payload = TurnFailureKind::EmptyAnswer { used_tools }.event_payload("");
            assert_eq!(payload["kind"], "empty_answer");
            assert_eq!(payload["retryable"], !used_tools);
            assert_eq!(payload["offerRepair"], false);
        }
    }

    #[test]
    fn a_failed_direct_tool_call_stops_the_turn_with_a_retry_and_no_repair_button() {
        let payload = TurnFailureKind::ToolError.event_payload("plugableiq - ask: Request timed out after 30s");
        assert_eq!(payload["kind"], "tool_error");
        assert_eq!(payload["retryable"], true);
        assert_eq!(payload["offerRepair"], false);
        assert!(payload["error"].as_str().unwrap().contains("Request timed out after 30s"));
    }
    use crate::protocol::OpenAIToolCallFunction;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    fn msg(role: &str, content: &str) -> ChatMessage {
        ChatMessage { role: role.into(), content: content.into(), system_prompt: None, tool_calls: None, tool_call_id: None }
    }

    fn call(id: &str) -> OpenAIToolCall {
        OpenAIToolCall {
            id: id.into(),
            call_type: "function".into(),
            function: OpenAIToolCallFunction { name: "srv___lookup".into(), arguments: "{}".into() },
        }
    }

    #[test]
    fn one_failed_probe_is_not_a_drop_two_in_a_row_are() {
        let mut t = ConnectivityTracker::new(true);
        assert_eq!(t.observe(false), None);
        assert_eq!(t.observe(true), None, "a good probe resets the count");
        assert_eq!(t.observe(false), None);
        assert_eq!(t.observe(false), Some(ConnectivityEvent::Dropped));
        assert_eq!(t.observe(false), None, "a drop is reported once");
        assert_eq!(t.observe(true), Some(ConnectivityEvent::Restored));
        assert_eq!(t.observe(true), None);
    }

    #[test]
    fn a_machine_with_no_network_at_the_start_never_reports_a_drop() {
        let mut t = ConnectivityTracker::new(false);
        for _ in 0..10 {
            assert_eq!(t.observe(false), None);
        }
        assert_eq!(t.observe(true), None, "coming online is not a restore of anything");
        assert_eq!(t.observe(false), None);
        assert_eq!(t.observe(false), Some(ConnectivityEvent::Dropped), "but a drop after that is");
    }

    #[tokio::test]
    async fn the_watch_returns_only_after_the_network_goes_away() {
        let calls = Arc::new(AtomicU32::new(0));
        let c = calls.clone();
        // online for the first three probes, then gone
        let probe = move || {
            let n = c.fetch_add(1, Ordering::SeqCst);
            async move { n < 3 }
        };
        tokio::time::timeout(Duration::from_secs(5), wait_for_drop(probe, Duration::from_millis(1)))
            .await
            .expect("the drop must be noticed");
        assert_eq!(calls.load(Ordering::SeqCst), 3 + DROP_CONFIRMATIONS);
    }

    #[tokio::test]
    async fn the_watch_stays_quiet_on_a_network_that_was_never_there() {
        let probe = || async { false };
        let r = tokio::time::timeout(Duration::from_millis(60), wait_for_drop(probe, Duration::from_millis(1))).await;
        assert!(r.is_err(), "no drop to report when the turn began offline");
    }

    #[tokio::test]
    async fn local_work_ignores_a_drop_and_remote_work_stops_once() {
        let local = run_with_connectivity(false, async {
            tokio::task::yield_now().await;
            "done"
        }, async { panic!("unexpected network probe") }).await;
        assert_eq!(local, Some("done"));
        let mut attempts = 0;
        let remote = run_with_connectivity(true, async {
            attempts += 1;
            std::future::pending::<()>().await
        }, async {}).await;
        assert_eq!(remote, None);
        assert_eq!(attempts, 1);
        assert_eq!(run_with_connectivity(true, async { 42 }, async {}).await, Some(42));
    }

    #[tokio::test]
    async fn closing_a_stop_channel_does_not_cancel_but_a_stop_before_polling_does() {
        let (tx, rx) = tokio::sync::watch::channel(false);
        drop(tx);
        assert!(tokio::time::timeout(Duration::from_millis(30), wait_until_true(rx)).await.is_err());
        let (_tx, rx) = tokio::sync::watch::channel(true);
        tokio::time::timeout(Duration::from_secs(1), wait_until_true(rx)).await.unwrap();
    }

    #[test]
    fn only_a_server_over_the_network_is_cut_off_by_a_drop() {
        assert!(tool_needs_network(&Transport::Http { url: "http://box:8787/mcp".into() }));
        assert!(!tool_needs_network(&Transport::Stdio));
    }

    #[test]
    fn a_half_written_tool_call_is_dropped_from_the_saved_partial_reply_but_the_words_stay() {
        assert_eq!(salvage_partial_reply("Let me look.\n<tool_call>{\"name\": \"sql_sel"), "Let me look.");
        assert_eq!(salvage_partial_reply("Done: <tool_call>{}</tool_call> ok"), "Done: <tool_call>{}</tool_call> ok");
        assert_eq!(salvage_partial_reply("  The answer is 4"), "The answer is 4");
        assert_eq!(salvage_partial_reply("<tool_call>{\"na"), "");
    }

    #[test]
    fn a_native_call_with_no_result_gets_an_interrupted_result_and_answered_ones_are_untouched() {
        let mut assistant = msg("assistant", "");
        assistant.tool_calls = Some(vec![call("a"), call("b")]);
        let mut done = msg("tool", "42 rows");
        done.tool_call_id = Some("a".into());
        let mut h = vec![msg("user", "q"), assistant, done];
        close_dangling_tool_calls(&mut h);
        assert_eq!(h.len(), 4);
        assert_eq!(h[3].role, "tool");
        assert_eq!(h[3].tool_call_id.as_deref(), Some("b"));
        assert!(h[3].content.starts_with("Interrupted"));
        assert_eq!(h[2].content, "42 rows");
        let before = h.len();
        close_dangling_tool_calls(&mut h);
        assert_eq!(h.len(), before, "closing twice adds nothing");
    }

    #[test]
    fn a_failed_turn_keeps_the_partial_words_and_every_tool_result_and_invents_no_reply() {
        let mut assistant = msg("assistant", "");
        assistant.tool_calls = Some(vec![call("a")]);
        let mut result = msg("tool", "{\"rows\":3}");
        result.tool_call_id = Some("a".into());
        let history = vec![msg("user", "how many?"), assistant, result];
        let saved = history_after_failed_turn(&history, "There are 3 rows, and I was about to <tool_call>{\"na");
        assert_eq!(saved.len(), 4);
        assert_eq!(saved[2].content, "{\"rows\":3}");
        assert_eq!(saved[3].role, "assistant");
        assert_eq!(saved[3].content, "There are 3 rows, and I was about to");
        let nothing = history_after_failed_turn(&history, "");
        assert_eq!(nothing.len(), 3, "no partial words, no assistant message");
        assert!(nothing.iter().all(|m| !m.content.contains("network")), "no notice text is saved into the transcript");
    }

    #[test]
    fn the_failure_event_says_what_happened_and_which_buttons_fit() {
        let drop = TurnFailureKind::NetworkDropped.event_payload("");
        assert_eq!(drop["kind"], "network_dropped");
        assert_eq!(drop["retryable"], false);
        assert_eq!(drop["offerRepair"], false);
        assert!(drop["error"].as_str().unwrap().contains("Check whether"));
        let engine = TurnFailureKind::EngineError.event_payload("It closed unexpectedly.");
        assert_eq!(engine["offerRepair"], true);
        assert!(engine["error"].as_str().unwrap().contains("It closed unexpectedly."));
    }

    // rc3 (Bob): "The previous answer is still stopping" came with a Repair button that could not help.
    #[test]
    fn a_stopped_answer_is_one_plain_message_without_a_repair_button() {
        let busy = engine_failure_kind(PREVIOUS_ANSWER_STILL_RUNNING, false).event_payload(PREVIOUS_ANSWER_STILL_RUNNING);
        assert_eq!(busy["error"], PREVIOUS_ANSWER_STILL_RUNNING);
        assert_eq!((busy["offerRepair"].clone(), busy["retryable"].clone()), (json!(false), json!(true)));
        assert_eq!(engine_failure_kind("It closed unexpectedly.", false), TurnFailureKind::EngineError);
        assert_eq!(TurnFailureKind::AnswerStopped { used_tools: true }.event_payload("x")["retryable"], false);
    }

    #[test]
    fn repeats_are_cut_from_a_saved_partial_reply_and_ordinary_text_is_not() {
        let looped = "There are three areas. I will check again. I will check again. I will check again. I will ch";
        assert_eq!(before_repetition(looped, " I will check again."), "There are three areas. I will check again.");
        assert_eq!(before_repetition(looped, "eck again. I will ch"), "There are three areas. I will check again. I will ch");
        assert_eq!(before_repetition("A plain answer.", "plain"), "A plain answer.");
        assert_eq!(before_repetition("é é é é", "é "), "é");
        assert_eq!(before_repetition("Done. Try again.  try AGAIN. Try  again. Tr", "tryagain."), "Done. Try again.");
    }

    #[test]
    fn the_engine_error_slot_is_read_once() {
        clear_engine_error();
        assert_eq!(take_engine_error(), None);
        note_engine_error("boom");
        assert_eq!(take_engine_error().as_deref(), Some("boom"));
        assert_eq!(take_engine_error(), None);
    }
}
