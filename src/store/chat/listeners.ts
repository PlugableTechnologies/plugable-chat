import { failedTurnNotice, type ChatErrorPayload } from './failed-turn';
import { appendTokenToBuffer } from './streaming-buffer';
import { embeddingEventToAction, epEventToAction } from './operations';
import { planFallback } from './fallback';
import type { StateCreator } from 'zustand';
import { invoke, listen } from '../../lib/api';
import { 
    ToolCallsPendingEvent, 
    ToolExecutingEvent, 
    ToolResultEvent, 
    ToolLoopFinishedEvent,
} from '../../lib/tool-calls';
import type { 
    ChatSummary, 
    Message, 
    ToolCallRecord,
    ModelInfo,
    OperationStatus,
} from './types';
import type { ModelIncompatibleNotice } from './slices/operation-status-slice';
import { parseFoundryModelStateEvent } from './helpers';
import type { EpRegistrationProgressEvent } from './ep-registration-status';
import type { GpuAssessment } from '../../lib/gpu-assessment';
import { DEFAULT_MODEL_TO_DOWNLOAD } from './constants';
import { searchModeLabel, type SearchModePayload } from '../../lib/search-mode';
import { runDirectToolLaunch } from './launch-direct-tool';

// Helper to log to backend terminal for debugging
const logToBackend = (message: string) => {
    invoke('log_to_terminal', { message }).catch(() => {});
};

// Module-level variables to hold unlisten functions
// This ensures they persist even if the store is recreated (though Zustand stores are usually singletons)
let unlistenToken: (() => void) | undefined;
let unlistenFinished: (() => void) | undefined;
let unlistenChatError: (() => void) | undefined;
let unlistenChatWarning: (() => void) | undefined;
let unlistenModelSelected: (() => void) | undefined;
let unlistenToolBlocked: (() => void) | undefined;
let unlistenChatSaved: (() => void) | undefined;
let unlistenSidebarUpdate: (() => void) | undefined;
let unlistenToolCallsPending: (() => void) | undefined;
let unlistenToolExecuting: (() => void) | undefined;
let unlistenToolHeartbeat: (() => void) | undefined;
let unlistenToolResult: (() => void) | undefined;
let unlistenToolLoopFinished: (() => void) | undefined;
let unlistenDownloadProgress: (() => void) | undefined;
let unlistenLoadComplete: (() => void) | undefined;
let unlistenServiceStopStarted: (() => void) | undefined;
let unlistenServiceStopComplete: (() => void) | undefined;
let unlistenServiceStartStarted: (() => void) | undefined;
let unlistenServiceStartComplete: (() => void) | undefined;
let unlistenServiceRestartStarted: (() => void) | undefined;
let unlistenServiceRestartComplete: (() => void) | undefined;
let unlistenSystemPrompt: (() => void) | undefined;
let unlistenRagProgress: (() => void) | undefined;
let unlistenModelStuck: (() => void) | undefined;
let unlistenModelFallback: (() => void) | undefined;
let unlistenChatNotice: (() => void) | undefined;
let unlistenEmbeddingInit: (() => void) | undefined;
let unlistenChatStreamStatus: (() => void) | undefined;
let unlistenEpRegistration: (() => void) | undefined;
let unlistenGpuAssessment: (() => void) | undefined;
let unlistenDownloadStarted: (() => void) | undefined;
let unlistenToolboxDownload: (() => void) | undefined;
let unlistenAvailableModelsChanged: (() => void) | undefined;
let unlistenModelStateChanged: (() => void) | undefined;
let unlistenStartupProgress: (() => void) | undefined;
let isSettingUp = false; // Guard against async race conditions
let listenerGenerationCounter = 0; // Generation counter to invalidate stale setup calls
let hasInitializedRagContext = false; // Only clear RAG context once on true app startup
let tokenLogChatId: string | null = null;
let tokenLogRecorded = false;

// Slice dependencies (what we need from the combined state)
interface ListenerSliceDeps {
    // Message state
    chatMessages: Message[];
    streamingMessages: Message[];
    streamingChatId: string | null;
    currentChatId: string | null;
    assistantStreamingActive: boolean;
    lastStreamActivityTs: number | null;
    
    // Operation status
    operationStatus: OperationStatus | null;
    dispatchOperation: (action: import('./operations').OperationAction) => void;
    dispatchDownload: (action: import('./downloads').DownloadAction) => void;
    setPendingFallbackDownload: (p: import('./slices/operation-status-slice').PendingFallbackDownload | null) => void;
    downloadModel: (modelName: string, label?: string) => Promise<boolean>;
    operations: import('./operations').OperationsMap;
    setModelIncompatibleNotice: (notice: ModelIncompatibleNotice | null) => void;
    setChatNotice: (notice: { level: 'warning' | 'error'; text: string; actions?: Array<'retry' | 'repair'> } | null) => void;
    setGpuAssessment: (a: GpuAssessment | null) => void;
    
    // Model state
    currentModel: string;
    cachedModels: { model_id: string; alias: string }[];
    
    // RAG state
    isIndexingRag: boolean;
    ragChunkCount: number;
    attachedPaths: string[];
    ragIndexedFiles: string[];
    
    // Tool execution
    toolExecution: any;
    
    // History
    isSearchingRelevance: boolean;
    relevanceSearchModeLabel: string | null;
    
    // Startup/handshake state
    handshakeComplete: boolean;
    performHandshake: () => Promise<any>;
    
    // Actions needed
    loadModel: (model: string) => Promise<void>;
    fetchCachedModels: () => Promise<void>;
    fetchModels: () => Promise<void>;
    fetchModelInfo: () => Promise<void>;
    fetchModelState: () => Promise<void>;
    modelState: { state: string; modelId?: string; errorMessage?: string };
    loadLaunchOverrides: () => Promise<void>;
    launchOverridesLoaded: boolean;
    launchModelOverride: string | null;
    launchInitialPrompt: string | null;
    launchPromptApplied: boolean;
    launchDirectToolLabel: string | null;
    sendLaunchPrompt: () => Promise<void>;
    advanceLaunchPromptQueue: () => Promise<void>;
    clearPendingSummary: (id: string) => void;
}

export interface ListenerSlice {
    isListening: boolean;
    setupListeners: () => Promise<void>;
    cleanupListeners: () => void;
}

const LAUNCH_MODEL_WAIT_TIMEOUT_MS = 10 * 60 * 1000;
const LAUNCH_MODEL_POLL_INTERVAL_MS = 300;

function launchModelMatches(readyModelId: string | undefined, requested: string): boolean {
    if (!readyModelId) return false;
    const ready = readyModelId.toLowerCase();
    const want = requested.trim().toLowerCase();
    // The backend also accepts a unique "<name>-..." / "<name>:..." prefix of a cached model.
    return ready === want || ready.startsWith(`${want}-`) || ready.startsWith(`${want}:`);
}

// Waits until the backend model state machine is Ready on the requested launch model.
// Returns false (after setting a visible backendError) if the override was rejected or the wait failed.
async function waitForLaunchModelReady<T extends ListenerSliceDeps>(
    get: () => T,
    set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
    launchModel: string
): Promise<boolean> {
    const fail = (message: string) => {
        console.error('[ChatStore] Launch model override failed:', message);
        set({ backendError: message } as any);
        return false;
    };
    const transientStates = new Set([
        'initializing', 'switching_model', 'unloading_model', 'loading_model', 'reconnecting', 'service_restarting',
    ]);
    const deadline = Date.now() + LAUNCH_MODEL_WAIT_TIMEOUT_MS;
    let requestedLoadFallback = false;

    while (Date.now() < deadline) {
        await get().fetchModelState();
        const modelState = get().modelState;
        if (transientStates.has(modelState.state)) {
            await new Promise((resolve) => setTimeout(resolve, LAUNCH_MODEL_POLL_INTERVAL_MS));
            continue;
        }

        // The backend records why an override was rejected before it leaves Initializing.
        const problem = await invoke<string | null>('get_launch_model_problem').catch(() => null);
        if (problem) return fail(problem);

        if (modelState.state === 'ready') {
            if (launchModelMatches(modelState.modelId, launchModel)) {
                set({ currentModel: modelState.modelId } as any);
                console.log('[ChatStore] Launch model ready:', modelState.modelId);
                return true;
            }
            if (requestedLoadFallback) {
                return fail(`Model ${launchModel} was requested at launch but ${modelState.modelId} is active.`);
            }
            // Backend did not apply the override at startup (e.g. it restarted); switch explicitly once.
            requestedLoadFallback = true;
            console.log('[ChatStore] Backend not on launch model, switching to:', launchModel);
            try {
                await get().loadModel(launchModel);
            } catch (e: any) {
                return fail(`Failed to load model ${launchModel}: ${e?.message || e}`);
            }
            continue;
        }
        return fail(
            `Model ${launchModel} was requested at launch but the model is unavailable (${modelState.errorMessage || modelState.state}).`
        );
    }
    return fail(`Timed out waiting for model ${launchModel} to become ready.`);
}

// Helper function to initialize models on startup
async function initializeModelsOnStartup<T extends ListenerSliceDeps>(
    get: () => T,
    set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void
) {
    console.log('[ChatStore] Starting model initialization...');
    
    try {
        // Load launch overrides (model / initial prompt) once
        if (!get().launchOverridesLoaded) {
            await get().loadLaunchOverrides();
        }

        // --direct-tool: the launch prompts go to an MCP tool, so they start as soon as that tool is connected, whatever
        // state the local model is in (it may never load). The model steps below carry on for the screen's sake.
        const directToolLaunch = !!get().launchDirectToolLabel;
        if (directToolLaunch) {
            void runDirectToolLaunch(get as any, set as any).catch((e) => console.error('[ChatStore] Direct-tool launch failed:', e));
        }

        // Step 1: Fetch available/cached models
        console.log('[ChatStore] Fetching cached models...');
        await get().fetchCachedModels();
        await get().fetchModels();
        await get().fetchModelInfo();
        
        const state = get();
        const cachedModels = state.cachedModels;
        
        // Sync current model and model state with backend
        try {
            // Fetch the model state machine state first
            await get().fetchModelState();
            
            const currentBackendModel = await invoke<ModelInfo | null>('get_current_model');
            if (currentBackendModel) {
                console.log('[ChatStore] Synced current model from backend:', currentBackendModel.id);
                set({ currentModel: currentBackendModel.id } as any);
            }
        } catch (syncError) {
            console.warn('[ChatStore] Failed to sync current model from backend:', syncError);
        }

        if (cachedModels.length === 0) {
            // No models available - attempt auto-download
            console.log('[ChatStore] No cached models found. Attempting auto-download of:', DEFAULT_MODEL_TO_DOWNLOAD);
            
            set({ currentModel: 'Downloading...' } as any);
            
            try {
                // Tracked: the entry always ends as done, error or cancelled.
                const downloaded = await get().downloadModel(DEFAULT_MODEL_TO_DOWNLOAD);
                if (downloaded) console.log('[ChatStore] Default model download complete');
                
                // Refresh models after download
                if (downloaded) await get().fetchModels();
                
                // Now load the model
                const updatedState = get();
                const downloadedModel = downloaded ? updatedState.cachedModels.find(m => 
                    m.model_id.toLowerCase().includes(DEFAULT_MODEL_TO_DOWNLOAD.toLowerCase())
                ) : undefined;
                
                if (downloadedModel) {
                    console.log('[ChatStore] Loading downloaded model:', downloadedModel.model_id);
                    await get().loadModel(downloadedModel.model_id);
                } else if (updatedState.cachedModels.length > 0) {
                    console.warn(`[ChatStore] Could not find ${DEFAULT_MODEL_TO_DOWNLOAD} after download, unexpected state`);
                    set({ currentModel: 'No models' } as any);
                } else {
                    set({ currentModel: 'No models' } as any);
                }
            } catch (downloadError: any) {
                console.error('[ChatStore] Failed to download default model:', downloadError);
                console.error('[ChatStore] Default model setup failed:', downloadError);
                set({ currentModel: 'No models' } as any);
            }
        } else {
            console.log('[ChatStore] Found', cachedModels.length, 'cached models. Getting current model from backend...');
            
            try {
                const currentModelInfo = await invoke<{ id: string } | null>('get_current_model');
                
                if (currentModelInfo) {
                    console.log('[ChatStore] ✅ Backend selected model:', currentModelInfo.id);
                    set({ currentModel: currentModelInfo.id } as any);
                } else {
                    console.log('[ChatStore] Backend has not selected a model yet, waiting for model-selected event...');
                    set({ currentModel: 'Loading...' } as any);
                }
            } catch (loadError: any) {
                console.error('[ChatStore] Failed to get current model from backend:', loadError);
                set({ backendError: `Failed to get model: ${loadError?.message || loadError}` } as any);
            }
        }

        // Launch model override: the backend applies it in its startup selection (ahead of
        // settings), so normally there is nothing to load here - we only wait until the backend
        // reports Ready on that model. The launch prompt must not run before that.
        const launchModel = directToolLaunch ? null : get().launchModelOverride;
        let launchModelReady = true;
        if (launchModel) {
            launchModelReady = await waitForLaunchModelReady(get, set, launchModel);
        }

        // Auto-send initial prompt if provided and not yet applied
        if (!directToolLaunch && get().launchInitialPrompt && !get().launchPromptApplied) {
            if (!launchModelReady) {
                // Visible message already set; do not run the prompt on some other model.
                set({ launchPromptApplied: true } as any);
            } else {
                try {
                    await get().sendLaunchPrompt();
                } catch (e: any) {
                    console.error('[ChatStore] Failed to send launch initial prompt:', e);
                }
            }
        }
    } catch (e: any) {
        console.error('[ChatStore] Model initialization error:', e);
        set({ operationStatus: null, currentModel: 'No models' } as any);
    }
}

export const createListenerSlice: StateCreator<
    ListenerSlice & ListenerSliceDeps,
    [],
    [],
    ListenerSlice
> = (set, get) => ({
    isListening: false,
    
    setupListeners: async () => {
        // Prevent duplicate listeners if already listening or currently setting up
        if (get().isListening || isSettingUp) {
            console.log("[ChatStore] Listeners already active or setting up. Skipping.");
            return;
        }

        isSettingUp = true;
        const myGeneration = listenerGenerationCounter;

        // Clear RAG context on app start to ensure fresh state
        // IMPORTANT: Only do this ONCE on true app startup, not on stall detector reconnections
        if (!hasInitializedRagContext) {
            hasInitializedRagContext = true;
            console.log('[ChatStore] Clearing RAG context on app startup...');
            set({ attachedPaths: [], ragChunkCount: 0, ragIndexedFiles: [] } as any);
            invoke<boolean>('clear_rag_context').catch(e => 
                console.error('[ChatStore] Failed to clear RAG context on startup:', e)
            );
        }

        // Clean up any existing listeners just in case (defensive)
        if (unlistenToken) { unlistenToken(); unlistenToken = undefined; }
        if (unlistenFinished) { unlistenFinished(); unlistenFinished = undefined; }

        console.log(`[ChatStore] Setting up event listeners (Gen: ${myGeneration})...`);
        logToBackend(`[FRONTEND] 🔧 Setting up event listeners (Gen: ${myGeneration})...`);

        try {
            console.log('[ChatStore] 📡 Registering chat-token listener...');
            const tokenListener = await listen<string>('chat-token', (event) => {
                const snapshot = get();
                const targetChatId = snapshot.streamingChatId || snapshot.currentChatId;

                // Log first token received - ALSO LOG TO BACKEND
                if (!tokenLogRecorded || tokenLogChatId !== targetChatId) {
                    const msgCount = snapshot.chatMessages.length;
                    const lastRole = snapshot.chatMessages[msgCount - 1]?.role || 'none';
                    const diagMsg = `[FRONTEND] 🔔 First chat-token received | chatId=${targetChatId?.slice(0,8)} | streaming=${snapshot.assistantStreamingActive} | msgCount=${msgCount} | lastRole=${lastRole} | token="${event.payload.substring(0, 30)}..."`;
                    console.log(diagMsg);
                    logToBackend(diagMsg);
                    tokenLogRecorded = true;
                    tokenLogChatId = targetChatId;
                }
                set((state) => {
                    // Ignore tokens if generation was stopped
                    if (!state.assistantStreamingActive) {
                        const warnMsg = `[FRONTEND] ⚠️ Token IGNORED: assistantStreamingActive=false | msgCount=${state.chatMessages.length}`;
                        console.warn(warnMsg);
                        logToBackend(warnMsg);
                        return state;
                    }
                    const now = Date.now();
                    
                    // Clear "Reconnecting" status if we're receiving tokens again
                    const shouldClearReconnecting = state.operationStatus?.message?.includes('Reconnecting');
                    const newOperationStatus = shouldClearReconnecting ? {
                        type: 'streaming' as const,
                        message: 'Generating response...',
                        startTime: state.operationStatus?.startTime || now,
                    } : state.operationStatus;
                    
                    // Check if we're streaming to a different chat than currently displayed
                    const targetChatId = state.streamingChatId;
                    const isStreamingToOtherChat = targetChatId && targetChatId !== state.currentChatId;
                    
                    if (isStreamingToOtherChat) {
                        // Append token to streamingMessages instead of current messages
                        return {
                            streamingMessages: appendTokenToBuffer(state.streamingMessages, event.payload, now),
                            lastStreamActivityTs: now,
                            operationStatus: newOperationStatus,
                        } as any;
                    }
                    
                    // Normal case: streaming to current chat
                    const lastMsg = state.chatMessages[state.chatMessages.length - 1];
                    if (lastMsg && lastMsg.role === 'assistant') {
                        const newMessages = [...state.chatMessages];
                        const newContent = lastMsg.content + event.payload;
                        newMessages[newMessages.length - 1] = {
                            ...lastMsg,
                            content: newContent
                        };
                        // Log first successful append
                        if (lastMsg.content.length === 0 && event.payload.length > 0) {
                            logToBackend(`[FRONTEND] ✅ First token appended to assistant message | newLen=${newContent.length}`);
                        }
                        return { chatMessages: newMessages, lastStreamActivityTs: now, operationStatus: newOperationStatus } as any;
                    }
                    // Token dropped - no assistant message to append to
                    const dropMsg = `[FRONTEND] ❌ Token DROPPED: lastRole=${lastMsg?.role || 'undefined'} | msgCount=${state.chatMessages.length}`;
                    logToBackend(dropMsg);
                    return { ...state, lastStreamActivityTs: now, operationStatus: newOperationStatus };
                });
            });

            console.log('[ChatStore] 📡 Registering chat-finished listener...');
            const finishedListener = await listen('chat-finished', () => {
                const snapshot = get();
                const lastMsg = snapshot.chatMessages[snapshot.chatMessages.length - 1];
                const contentLen = lastMsg?.content?.length || 0;
                const finishMsg = `[FRONTEND] 🏁 chat-finished | msgCount=${snapshot.chatMessages.length} | lastRole=${lastMsg?.role} | contentLen=${contentLen}`;
                console.log(finishMsg);
                logToBackend(finishMsg);
                tokenLogRecorded = false;
                tokenLogChatId = null;
                set({ 
                    assistantStreamingActive: false,
                    streamingChatId: null,
                    streamingMessages: [],
                    operationStatus: null,
                    lastStreamActivityTs: Date.now(),
                } as any);
                // A launch with --prompts-file runs its next prompt in a fresh chat; otherwise the queue is empty and this does nothing.
                get().advanceLaunchPromptQueue().catch((e: unknown) => console.error('[ChatStore] Failed to start the next launch prompt:', e));
            });

            // Chat error listener - fatal errors during chat
            const chatErrorListener = await listen<ChatErrorPayload>('chat-error', (event) => {
                const { error } = event.payload;
                console.error(`[ChatStore] ❌ chat-error: ${error}`);
                logToBackend(`[FRONTEND] ❌ chat-error: ${error}`);
                // A turn the backend stopped on purpose (network drop, engine error) has its own notice with
                // Retry (and Repair); the words written so far are already in the chat and saved.
                const stopped = failedTurnNotice(event.payload);
                if (stopped) {
                    // A tool that failed never wrote a word: drop the empty answer so Retry does not stack a second one.
                    if (event.payload.kind === 'tool_error' || event.payload.kind === 'empty_answer') {
                        const messages = get().chatMessages;
                        const last = messages[messages.length - 1];
                        if (last?.role === 'assistant' && !last.toolCalls?.length &&
                            (!last.content || (event.payload.kind === 'empty_answer' && event.payload.retryable))) {
                            set({ chatMessages: messages.slice(0, -1) } as any);
                        }
                    }
                    set({ assistantStreamingActive: false } as any);
                    get().setChatNotice(stopped);
                    return;
                }
                set({
                    assistantStreamingActive: false,
                    operationStatus: {
                        type: 'error',
                        message: error,
                        startTime: Date.now(),
                    },
                    statusBarDismissed: false,
                } as any);
                // Auto-dismiss after 10 seconds
                setTimeout(() => {
                    const currentState = get();
                    if (currentState.operationStatus?.type === 'error' && currentState.operationStatus?.message === error) {
                        set({ operationStatus: null } as any);
                    }
                }, 10000);
            });

            // Chat warning listener - non-fatal warnings
            const chatWarningListener = await listen<{ message: string }>('chat-warning', (event) => {
                const { message } = event.payload;
                console.warn(`[ChatStore] ⚠️ chat-warning: ${message}`);
                logToBackend(`[FRONTEND] ⚠️ chat-warning: ${message}`);
                set({
                    operationStatus: {
                        type: 'streaming',
                        message: `Warning: ${message}`,
                        startTime: Date.now(),
                    },
                    statusBarDismissed: false,
                } as any);
                // Auto-dismiss after 5 seconds
                setTimeout(() => {
                    const currentState = get();
                    if (currentState.operationStatus?.message?.includes(message)) {
                        set({ operationStatus: null } as any);
                    }
                }, 5000);
            });

            // First-run download of GPU execution providers (about 1.5 GB, several minutes)
            const epRegistrationListener = await listen<EpRegistrationProgressEvent>('ep-registration-progress', (event) => {
                const action = epEventToAction(event.payload);
                if (action) get().dispatchOperation(action);
            });

            // Why the GPU is or is not in use: the backend pushes every change, and the first answer
            // is fetched now because the event may have fired before this listener existed.
            const gpuAssessmentListener = await listen<GpuAssessment>('gpu-assessment', (event) => {
                get().setGpuAssessment(event.payload);
            });
            invoke<GpuAssessment>('get_gpu_assessment', { refresh: false })
                .then((a) => get().setGpuAssessment(a))
                .catch((e) => console.warn('[ChatStore] get_gpu_assessment failed:', e));

            // Chat stream status listener
            const chatStreamStatusListener = await listen<{ phase: string; message: string; time_to_first_response_ms?: number }>('chat-stream-status', (event) => {
                const { phase, message } = event.payload;
                const now = Date.now();
                console.log(`[ChatStore] 📡 chat-stream-status: phase=${phase}, message=${message}`);
                
                if (phase === 'prewarming') {
                    set((state) => {
                        if (state.assistantStreamingActive) return state;
                        return {
                            operationStatus: {
                                type: 'loading',
                                message,
                                startTime: state.operationStatus?.startTime || now,
                            },
                            statusBarDismissed: false,
                        } as any;
                    });
                    return;
                }
                
                if (phase === 'prewarm_complete') {
                    set((state) => {
                        if (state.operationStatus?.type === 'loading') {
                            return { operationStatus: null } as any;
                        }
                        return state;
                    });
                    return;
                }

                // The warm-up could not load the model. Replace the "Loading..." status so it
                // does not stay on screen; the model still loads on first use.
                // It arrives after the switch already reported "loaded" and cleared its own status, so
                // it must show whenever nothing is streaming, not only while "loading" is on screen.
                if (phase === 'prewarm_failed') {
                    set((state) => {
                        if (!state.assistantStreamingActive) {
                            return {
                                operationStatus: { type: 'error', message, startTime: now },
                                statusBarDismissed: false,
                            } as any;
                        }
                        return state;
                    });
                    return;
                }
                
                set((state) => {
                    if (!state.assistantStreamingActive) {
                        console.log(`[ChatStore] chat-stream-status ignored: not streaming`);
                        return state;
                    }
                    return {
                        operationStatus: {
                            type: 'streaming',
                            message,
                            startTime: state.operationStatus?.startTime || now,
                        },
                        lastStreamActivityTs: now,
                    } as any;
                });
            });
            
            const systemPromptListener = await listen<{ chat_id?: string; generation_id?: number; prompt: string }>('system-prompt', (event) => {
                set((state) => {
                    const prompt = event.payload?.prompt;
                    if (!prompt) return state;

                    const payloadChatId = event.payload?.chat_id;
                    const streamingTarget = state.streamingChatId;
                    const streamingMatches = streamingTarget && payloadChatId && streamingTarget === payloadChatId;

                    const applyPrompt = (messages: Message[]) => {
                        if (!messages.length) return messages;
                        const last = messages[messages.length - 1];
                        if (last.role !== 'assistant') return messages;
                        const updated = [...messages];
                        updated[updated.length - 1] = { ...last, systemPromptText: prompt };
                        return updated;
                    };

                    if (streamingMatches && state.streamingMessages.length > 0) {
                        return { streamingMessages: applyPrompt(state.streamingMessages) } as any;
                    }

                    if (!payloadChatId || payloadChatId === state.currentChatId) {
                        return { chatMessages: applyPrompt(state.chatMessages) } as any;
                    }

                    return state;
                });
            });
            
            // Model download progress listener
            // `file` is the name the download was requested with, i.e. the download's id.
            const downloadProgressListener = await listen<{ file: string; progress: number }>('model-download-progress', (event) => {
                get().dispatchDownload({ type: 'progress', id: event.payload.file, percent: event.payload.progress });
            });

            // Backend announces which model it resolved before the download starts
            const downloadStartedListener = await listen<{ id?: string; model: string; size_bytes?: number }>('model-download-started', (event) => {
                const { id, model, size_bytes } = event.payload;
                get().dispatchDownload({ type: 'started', id: id ?? model, label: model, sizeBytes: size_bytes ?? undefined });
            });

            // Toolbox auto-download (database sources)
            const toolboxDownloadListener = await listen<{ percent: number; file?: string }>('toolbox-download-progress', (event) => {
                get().dispatchOperation({
                    type: event.payload.percent >= 100 ? 'done' : 'progress',
                    key: 'toolbox-download',
                    message: 'Downloading database toolbox',
                    percent: event.payload.percent,
                    file: event.payload.file,
                });
            });
            
            // Model load complete listener
            const loadCompleteListener = await listen<{ model: string; success: boolean; error?: string }>('model-load-complete', (event) => {
                console.log(`[ChatStore] Model load complete: ${event.payload.model}, success=${event.payload.success}`);
                if (event.payload.success) {
                    set({
                        operationStatus: {
                            type: 'loading',
                            message: `${event.payload.model} loaded successfully`,
                            completed: true,
                            startTime: Date.now(),
                        },
                        currentModel: event.payload.model,
                    } as any);
                    setTimeout(() => {
                        const currentState = get();
                        if (currentState.operationStatus?.completed) {
                            set({ operationStatus: null } as any);
                        }
                    }, 3000);
                } else {
                    set({
                        operationStatus: {
                            type: 'loading',
                            message: `Failed to load ${event.payload.model}: ${event.payload.error || 'Unknown error'}`,
                            startTime: Date.now(),
                        },
                    } as any);
                }
            });

            // RAG progress listener
            const ragProgressListener = await listen<{ 
                phase: string; 
                total_files: number; 
                processed_files: number; 
                total_chunks: number; 
                processed_chunks: number; 
                current_file: string; 
                is_complete: boolean;
                extraction_progress?: number;
                extraction_total_pages?: number;
                compute_device?: string;
            }>('rag-progress', (event) => {
                const { 
                    phase, 
                    total_files, 
                    processed_files, 
                    total_chunks, 
                    processed_chunks, 
                    current_file, 
                    is_complete,
                    extraction_progress,
                    extraction_total_pages,
                    compute_device
                } = event.payload;
                
                console.log(`[ChatStore] rag-progress: phase=${phase}, is_complete=${is_complete}, device=${compute_device}`);
                
                const currentState = get();
                if (!currentState.isIndexingRag && !is_complete) {
                    console.log('[ChatStore] rag-progress: ignoring stale event (isIndexingRag=false)');
                    return;
                }
                
                let message = 'Processing documents...';
                let progress = 0;
                const deviceSuffix = compute_device ? ` [${compute_device}]` : '';

                switch (phase) {
                    case 'collecting_files':
                        message = 'Scanning directories...';
                        break;
                    case 'reading_files':
                        message = `Reading file ${processed_files + 1} of ${total_files}`;
                        progress = total_files > 0 ? (processed_files / total_files) * 100 : 0;
                        break;
                    case 'extracting_text':
                        const fileName = current_file.split('/').pop() || current_file;
                        if (extraction_progress !== undefined && extraction_total_pages !== undefined) {
                            message = `Extracting text from ${fileName} (${extraction_progress}% - page ${Math.ceil(extraction_progress * extraction_total_pages / 100)} of ${extraction_total_pages})`;
                            progress = extraction_progress;
                        } else {
                            message = `Extracting text from ${fileName}`;
                            progress = total_files > 0 ? (processed_files / total_files) * 100 : 0;
                        }
                        break;
                    case 'chunking':
                        message = `Chunking ${current_file.split('/').pop() || current_file}...`;
                        progress = total_files > 0 ? (processed_files / total_files) * 100 : 0;
                        break;
                    case 'checking_cache':
                        message = 'Checking embedding cache...';
                        break;
                    case 'generating_embeddings':
                        message = `Generating embeddings${deviceSuffix}: ${processed_chunks} / ${total_chunks}`;
                        progress = total_chunks > 0 ? (processed_chunks / total_chunks) * 100 : 0;
                        break;
                    case 'saving':
                        message = 'Saving to database...';
                        break;
                    case 'complete':
                        message = 'Indexing complete';
                        progress = 100;
                        break;
                }
                
                set((state) => ({
                    operationStatus: {
                        type: 'indexing',
                        message,
                        currentFile: current_file,
                        progress,
                        completed: is_complete,
                        startTime: state.operationStatus?.startTime || Date.now(),
                    },
                    ragChunkCount: processed_chunks || state.ragChunkCount,
                } as any));

                if (is_complete) {
                    setTimeout(() => {
                        const state = get();
                        if (state.operationStatus?.completed && state.operationStatus?.type === 'indexing') {
                            set({ operationStatus: null } as any);
                        }
                    }, 3000);
                }
            });

            // Embedding model init progress listener
            const embeddingInitListener = await listen<{ message: string; is_complete: boolean; error?: boolean }>('embedding-init-progress', (event) => {
                const { message, is_complete } = event.payload;
                console.log(`[ChatStore] Embedding init: ${message} (complete=${is_complete})`);
                
                get().dispatchOperation(embeddingEventToAction(event.payload));
            });

            const modelSelectedListener = await listen<string>('model-selected', (event) => {
                set({ currentModel: event.payload } as any);
            });

            // Model state machine changes
            const modelStateChangedListener = await listen<any>('model-state-changed', (event) => {
                const parsed = parseFoundryModelStateEvent(event.payload);
                console.log(`[ChatStore] Model state changed: ${parsed.state}`, parsed);
                set({
                    modelState: parsed,
                    isModelReady: parsed.state === 'ready',
                } as any);
                
                if (parsed.state === 'ready' && parsed.modelId) {
                    set({ currentModel: parsed.modelId } as any);
                }
            });
            
            // HANDSHAKE PROTOCOL: Signal frontend is ready and receive full state snapshot.
            // This replaces the old pattern of emitting events before listeners were set up.
            // The handshake ensures we receive complete state atomically after listeners are ready.
            console.log('[ChatStore] Performing startup handshake with backend...');
            get().performHandshake().then((snapshot) => {
                if (snapshot) {
                    console.log('[ChatStore] Handshake successful, state synchronized');
                    // Fetch cached models for the UI dropdown (uses different format than snapshot)
                    get().fetchCachedModels();
                } else {
                    console.warn('[ChatStore] Handshake failed, falling back to individual fetches');
                    // Fallback: try individual fetches if handshake fails
                    get().fetchModelState().catch((e) => {
                        console.warn('[ChatStore] Fallback model state fetch failed:', e);
                    });
                    get().fetchCachedModels();
                }
            }).catch((e) => {
                console.error('[ChatStore] Handshake error:', e);
            });

            // Available models changed
            const availableModelsChangedListener = await listen<string[]>('available-models-changed', (event) => {
                const models = event.payload;
                console.log(`[ChatStore] Available models changed: ${models.length} models`);
                set((state) => ({
                    availableModels: models,
                    currentModel: state.currentModel === 'No models' && models.length > 0
                        ? models[0]
                        : state.currentModel
                } as any));
                get().fetchCachedModels();
                get().fetchModelInfo();
            });

            // Startup progress updates from backend
            const startupProgressListener = await listen<any>('startup-progress', (event) => {
                const payload = event.payload;
                console.log(`[ChatStore] Startup progress: ${payload.message}`, payload.startup_state);
                
                // Parse and update startup state
                const startupState = payload.startup_state?.state || 'initializing';
                const isAppReady = startupState === 'ready';
                
                // Update subsystem status
                const subsystemStatus = payload.subsystem_status || {};
                const isFoundryReady = subsystemStatus.foundry_service?.status === 'ready';
                const isChatReady = isFoundryReady && subsystemStatus.model?.status === 'ready';
                const isEmbeddingReady = subsystemStatus.cpu_embedding?.status === 'ready';
                
                // If we just transitioned to ready, mark handshake as complete
                // (backend became ready after frontend already called frontend_ready)
                const currentHandshakeComplete = get().handshakeComplete;
                const shouldCompleteHandshake = isAppReady && !currentHandshakeComplete;
                
                if (shouldCompleteHandshake) {
                    console.log('[ChatStore] Backend became ready via progress event, completing handshake');
                    // Refetch the full snapshot to get current model info
                    get().performHandshake().then((snapshot) => {
                        if (snapshot) {
                            console.log('[ChatStore] Re-handshake successful after backend ready');
                            get().fetchCachedModels();
                        }
                    });
                }
                
                set({
                    startupState,
                    subsystemStatus: payload.subsystem_status,
                    isAppReady,
                    isFoundryReady,
                    isChatReady,
                    isEmbeddingReady,
                } as any);
            });
            
            // Tool blocked by state machine
            const toolBlockedListener = await listen<{ tool: string; state: string; message: string }>('tool-blocked', (event) => {
                console.warn(`[ChatStore] Tool blocked: ${event.payload.tool} in state ${event.payload.state}`);
                set({
                    operationStatus: {
                        type: 'streaming',
                        message: `Tool ${event.payload.tool} blocked: ${event.payload.message}`,
                        startTime: Date.now(),
                    },
                    statusBarDismissed: false,
                } as any);
                setTimeout(() => {
                    const currentState = get();
                    if (currentState.operationStatus?.message?.includes('blocked')) {
                        set({ operationStatus: null } as any);
                    }
                }, 5000);
            });
            
            const chatSavedListener = await listen<string>('chat-saved', async (event) => {
                const chatId = event.payload;
                console.log(`[ChatStore] chat-saved event received for: ${chatId.slice(0, 8)}...`);
                get().clearPendingSummary(chatId);
                console.log(`[ChatStore] Cleared pending summary for ${chatId.slice(0, 8)}`);
            });

            const sidebarUpdateListener = await listen<ChatSummary[]>('sidebar-update', (event) => {
                if (get().isSearchingRelevance) {
                    set({ relevanceResults: event.payload, isSearchingRelevance: false } as any);
                }
            });

            const sidebarSearchModeListener = await listen<SearchModePayload>('sidebar-search-mode', (event) => {
                set({ relevanceSearchModeLabel: searchModeLabel(event.payload) } as any);
            });
            const unlistenSidebarSearch = () => { sidebarUpdateListener(); sidebarSearchModeListener(); };

            // Model stuck listener
            const modelStuckListener = await listen<{ pattern: string; repetitions: number; score: number }>('model-stuck', (event) => {
                const { pattern, repetitions } = event.payload;
                console.warn(`[ChatStore] 🛑 Model stuck in loop: "${pattern}" repeated ${repetitions} times`);
                set({ 
                    modelStuckWarning: `Model appeared stuck in a loop (repeated "${pattern}"). Response was automatically cancelled.`,
                    statusBarDismissed: false
                } as any);
                
                setTimeout(() => {
                    const state = get();
                    if ((state as any).modelStuckWarning?.includes(pattern)) {
                        set({ modelStuckWarning: null } as any);
                    }
                }, 15000);
            });

            // App notices travel on their own event, never as chat tokens, so they are not
            // persisted or sent back to the next model as history.
            const chatNoticeListener = await listen<{ level: 'warning' | 'error'; text: string }>('chat-notice', (event) => {
                get().setChatNotice({ level: event.payload.level, text: event.payload.text });
            });

            // Model fallback listener
            const modelFallbackListener = await listen<{ current_model: string; fallback_model: string; fallback_resolved_name?: string | null; fallback_size_bytes?: number | null; error: string; reason?: string; alternative_model?: string | null }>('model-fallback-required', async (event) => {
                const { current_model, fallback_model, error, reason, alternative_model } = event.payload;
                console.warn(`[ChatStore] 🔄 Model fallback required: ${current_model} -> ${fallback_model}, error: ${error}`);
                // Tell the user why (not just that we switched) and offer the CPU build if cached.
                get().setModelIncompatibleNotice({
                    model: current_model,
                    reason: reason || error,
                    alternativeModel: alternative_model ?? null,
                });
                
                const plan = planFallback(event.payload, get().cachedModels, get().currentModel);
                if (plan.kind === 'switch') {
                    const fallbackName = plan.name;
                    console.log(`[ChatStore] Switching to fallback model: ${plan.modelId}`);
                    set({
                        operationStatus: {
                            type: 'loading',
                            message: `“${current_model}” isn’t compatible with your Foundry Local version — switching to ${fallbackName}…`,
                            startTime: Date.now(),
                        },
                        statusBarDismissed: false,
                    } as any);

                    try {
                        await get().loadModel(plan.modelId);
                        await invoke('set_model', { model: plan.modelId });
                        set({
                            operationStatus: {
                                type: 'loading',
                                message: `Switched to ${fallbackName}`,
                                completed: true,
                                startTime: Date.now(),
                            },
                        } as any);
                        setTimeout(() => {
                            if (get().operationStatus?.completed) {
                                set({ operationStatus: null } as any);
                            }
                        }, 5000);
                    } catch (loadError: any) {
                        console.error('[ChatStore] Failed to load fallback model:', loadError);
                        set({
                            backendError: `Failed to load fallback model: ${loadError.message || loadError}`,
                            operationStatus: null,
                        } as any);
                    }
                } else if (plan.kind === 'confirm-download') {
                    // Never download unasked: the status bar asks, and only a click starts it.
                    console.log(`[ChatStore] Fallback model ${fallback_model} is not on disk; asking before downloading.`);
                    get().setPendingFallbackDownload({
                        failedModel: current_model,
                        model: plan.model,
                        label: plan.label,
                        sizeBytes: plan.sizeBytes,
                    });
                }
            });

            // Tool execution event listeners
            const toolCallsPendingListener = await listen<ToolCallsPendingEvent>('tool-calls-pending', (event) => {
                console.log(`[ChatStore] Tool calls pending: ${event.payload.approval_key}`, event.payload.calls);
                set({
                    pendingToolApproval: {
                        approvalKey: event.payload.approval_key,
                        calls: event.payload.calls,
                        iteration: event.payload.iteration,
                    }
                } as any);
            });

            const toolExecutingListener = await listen<ToolExecutingEvent>('tool-executing', (event) => {
                const { server, tool, arguments: payloadArgs } = event.payload;
                const toolName = tool;
                if (toolName === 'python_execution') {
                    const codeLines = Array.isArray((payloadArgs as any)?.code)
                        ? (payloadArgs as any).code.length
                        : undefined;
                    console.info(`[ChatStore] 🐍 python_execution triggered on ${server} (code_lines=${codeLines ?? 'unknown'})`);
                } else {
                    console.log(`[ChatStore] Tool executing: ${server}::${toolName}`);
                }
                const displayName = toolName === 'python_execution' 
                    ? 'Running Python code...' 
                    : toolName === 'tool_search'
                    ? 'Searching for tools...'
                    : `Executing ${toolName}...`;
                const scheduleUpdate = () => set((state) => ({
                    toolExecution: {
                        ...state.toolExecution,
                        currentTool: { 
                            server, 
                            tool: toolName,
                            arguments: payloadArgs,
                            startTime: Date.now(),
                        },
                    },
                    operationStatus: {
                        type: 'streaming',
                        message: displayName,
                        startTime: state.operationStatus?.startTime || Date.now(),
                    },
                    statusBarDismissed: false,
                    lastStreamActivityTs: Date.now(),
                } as any));

                if (typeof queueMicrotask === 'function') {
                    queueMicrotask(scheduleUpdate);
                } else {
                    setTimeout(scheduleUpdate, 0);
                }
            });

            const toolHeartbeatListener = await listen<{ server: string; tool: string; elapsed_ms: number; beat: number }>('tool-heartbeat', (event) => {
                set((state) => {
                    const current = state.toolExecution.currentTool;
                    if (!current) return state;
                    if (current.server !== event.payload.server || current.tool !== event.payload.tool) {
                        return state;
                    }
                    return {
                        toolExecution: {
                            ...state.toolExecution,
                            lastHeartbeatTs: Date.now(),
                        },
                        lastStreamActivityTs: Date.now(),
                    } as any;
                });
            });

            const toolResultListener = await listen<ToolResultEvent>('tool-result', (event) => {
                console.log(`[ChatStore] Tool result: ${event.payload.server}::${event.payload.tool}, error=${event.payload.is_error}`);
                set((state) => {
                    const startTime = state.toolExecution.currentTool?.startTime;
                    const durationMs = startTime ? Date.now() - startTime : undefined;
                    
                    const toolCallRecord: ToolCallRecord = {
                        id: `tool-${Date.now()}-${Math.random().toString(36).substr(2, 9)}`,
                        server: event.payload.server,
                        tool: event.payload.tool,
                        arguments: state.toolExecution.currentTool?.arguments || {},
                        result: event.payload.result,
                        isError: event.payload.is_error,
                        durationMs,
                    };
                    
                    const newMessages = [...state.chatMessages];
                    const lastIdx = newMessages.length - 1;
                    if (lastIdx >= 0 && newMessages[lastIdx].role === 'assistant') {
                        const existingToolCalls = newMessages[lastIdx].toolCalls || [];
                        newMessages[lastIdx] = {
                            ...newMessages[lastIdx],
                            toolCalls: [...existingToolCalls, toolCallRecord],
                        };
                    }
                    
                    const newOperationStatus = event.payload.is_error
                        ? {
                            type: 'streaming' as const,
                            message: `Tool error: ${event.payload.tool} - retrying...`,
                            startTime: state.operationStatus?.startTime || Date.now(),
                        }
                        : {
                            type: 'streaming' as const,
                            message: 'Generating response...',
                            startTime: state.operationStatus?.startTime || Date.now(),
                        };
                    
                    return {
                        chatMessages: newMessages,
                        operationStatus: newOperationStatus,
                        toolExecution: {
                            ...state.toolExecution,
                            currentTool: null,
                            lastResult: {
                                server: event.payload.server,
                                tool: event.payload.tool,
                                result: event.payload.result,
                                isError: event.payload.is_error,
                            },
                        },
                        lastStreamActivityTs: Date.now(),
                    } as any;
                });
            });

            const toolLoopFinishedListener = await listen<ToolLoopFinishedEvent>('tool-loop-finished', (event) => {
                console.log(`[ChatStore] Tool loop finished: ${event.payload.iterations} iterations, hadToolCalls=${event.payload.had_tool_calls}`);
                set((state) => ({
                    toolExecution: {
                        ...state.toolExecution,
                        currentTool: null,
                        totalIterations: event.payload.iterations,
                        hadToolCalls: event.payload.had_tool_calls,
                    },
                    pendingToolApproval: null,
                    lastStreamActivityTs: Date.now(),
                } as any));
            });

            // Service restart listeners
            const serviceStopStartedListener = await listen<{ message: string }>('service-stop-started', (event) => {
                console.log(`[ChatStore] Service stop started: ${event.payload.message}`);
                set({
                    operationStatus: {
                        type: 'reloading',
                        message: event.payload.message || 'Stopping Foundry service...',
                        startTime: Date.now(),
                    },
                    statusBarDismissed: false,
                } as any);
            });

            const serviceStopCompleteListener = await listen<{ success: boolean; message?: string; error?: string }>('service-stop-complete', (event) => {
                console.log(`[ChatStore] Service stop complete: success=${event.payload.success}`);
                const baseStart = get().operationStatus?.startTime || Date.now();
                set({
                    operationStatus: {
                        type: 'reloading',
                        message: event.payload.success
                            ? (event.payload.message || 'Service stopped')
                            : `Service stop failed: ${event.payload.error || 'Unknown error'}`,
                        startTime: baseStart,
                        completed: event.payload.success ? false : undefined,
                    },
                    statusBarDismissed: false,
                } as any);
            });

            const serviceStartStartedListener = await listen<{ message: string }>('service-start-started', (event) => {
                console.log(`[ChatStore] Service start started: ${event.payload.message}`);
                const baseStart = get().operationStatus?.startTime || Date.now();
                set({
                    operationStatus: {
                        type: 'reloading',
                        message: event.payload.message || 'Starting Foundry service...',
                        startTime: baseStart,
                    },
                    statusBarDismissed: false,
                } as any);
            });

            const serviceStartCompleteListener = await listen<{ success: boolean; message?: string; error?: string }>('service-start-complete', (event) => {
                console.log(`[ChatStore] Service start complete: success=${event.payload.success}`);
                const baseStart = get().operationStatus?.startTime || Date.now();
                set({
                    operationStatus: {
                        type: 'reloading',
                        message: event.payload.success
                            ? (event.payload.message || 'Service started')
                            : `Service start failed: ${event.payload.error || 'Unknown error'}`,
                        startTime: baseStart,
                        completed: event.payload.success ? false : undefined,
                    },
                    statusBarDismissed: false,
                } as any);
            });

            const serviceRestartStartedListener = await listen<{ message: string }>('service-restart-started', (event) => {
                console.log(`[ChatStore] Service restart started: ${event.payload.message}`);
                set({
                    operationStatus: {
                        type: 'reloading',
                        message: event.payload.message,
                        startTime: Date.now(),
                    },
                } as any);
            });

            const serviceRestartCompleteListener = await listen<{ success: boolean; message?: string; error?: string }>('service-restart-complete', (event) => {
                console.log(`[ChatStore] Service restart complete: success=${event.payload.success}`);
                const baseStart = get().operationStatus?.startTime || Date.now();
                if (event.payload.success) {
                    set({
                        operationStatus: {
                            type: 'reloading',
                            message: event.payload.message || 'Service restarted successfully',
                            completed: true,
                            startTime: baseStart,
                        },
                    } as any);
                    setTimeout(() => {
                        const currentState = get();
                        if (currentState.operationStatus?.completed && currentState.operationStatus?.type === 'reloading') {
                            set({ operationStatus: null } as any);
                        }
                    }, 3000);
                } else {
                    set({
                        operationStatus: {
                            type: 'reloading',
                            message: `Service restart failed: ${event.payload.error || 'Unknown error'}`,
                            startTime: baseStart,
                        },
                    } as any);
                    setTimeout(() => {
                        const currentState = get();
                        if (currentState.operationStatus?.type === 'reloading' && !currentState.operationStatus?.completed) {
                            set({ operationStatus: null } as any);
                        }
                    }, 10000);
                }
            });

            // Critical check: did cleanup happen while we were awaiting?
            if (listenerGenerationCounter !== myGeneration) {
                console.log(`[ChatStore] Setup aborted due to generation mismatch (${myGeneration} vs ${listenerGenerationCounter}). Cleaning up new listeners.`);
                tokenListener();
                finishedListener();
                chatErrorListener();
                chatWarningListener();
                modelSelectedListener();
                modelStuckListener();
                modelFallbackListener();
                chatNoticeListener();
                toolBlockedListener();
                chatSavedListener();
                unlistenSidebarSearch();
                toolCallsPendingListener();
                toolExecutingListener();
                toolResultListener();
                toolLoopFinishedListener();
                systemPromptListener();
                downloadProgressListener();
                downloadStartedListener();
                toolboxDownloadListener();
                loadCompleteListener();
                ragProgressListener();
                serviceStopStartedListener();
                serviceStopCompleteListener();
                serviceStartStartedListener();
                serviceStartCompleteListener();
                serviceRestartStartedListener();
                serviceRestartCompleteListener();
                embeddingInitListener();
                chatStreamStatusListener();
                epRegistrationListener();
                gpuAssessmentListener();
                availableModelsChangedListener();
                modelStateChangedListener();
                startupProgressListener();
                toolHeartbeatListener();
                isSettingUp = false;
                return;
            }

            // Assign to module variables
            unlistenToken = tokenListener;
            unlistenFinished = finishedListener;
            unlistenChatError = chatErrorListener;
            unlistenChatWarning = chatWarningListener;
            unlistenChatStreamStatus = chatStreamStatusListener;
            unlistenEpRegistration = epRegistrationListener;
            unlistenGpuAssessment = gpuAssessmentListener;
            unlistenDownloadStarted = downloadStartedListener;
            unlistenToolboxDownload = toolboxDownloadListener;
            unlistenModelSelected = modelSelectedListener;
            unlistenModelStateChanged = modelStateChangedListener;
            unlistenToolBlocked = toolBlockedListener;
            unlistenToolCallsPending = toolCallsPendingListener;
            unlistenToolExecuting = toolExecutingListener;
            unlistenToolHeartbeat = toolHeartbeatListener;
            unlistenToolResult = toolResultListener;
            unlistenToolLoopFinished = toolLoopFinishedListener;
            unlistenSystemPrompt = systemPromptListener;
            unlistenChatSaved = chatSavedListener;
            unlistenSidebarUpdate = unlistenSidebarSearch;
            unlistenModelStuck = modelStuckListener;
            unlistenModelFallback = modelFallbackListener;
            unlistenChatNotice = chatNoticeListener;
            unlistenDownloadProgress = downloadProgressListener;
            unlistenLoadComplete = loadCompleteListener;
            unlistenRagProgress = ragProgressListener;
            unlistenEmbeddingInit = embeddingInitListener;
            unlistenServiceStopStarted = serviceStopStartedListener;
            unlistenServiceStopComplete = serviceStopCompleteListener;
            unlistenServiceStartStarted = serviceStartStartedListener;
            unlistenServiceStartComplete = serviceStartCompleteListener;
            unlistenServiceRestartStarted = serviceRestartStartedListener;
            unlistenServiceRestartComplete = serviceRestartCompleteListener;
            unlistenAvailableModelsChanged = availableModelsChangedListener;
            unlistenStartupProgress = startupProgressListener;
            
            console.log('[ChatStore] ✅ All event listeners registered successfully');
            logToBackend('[FRONTEND] ✅ All event listeners registered successfully');

            set({ isListening: true } as any);
            console.log(`[ChatStore] Event listeners active (Gen: ${myGeneration}).`);
            
            // Initialize models on startup
            initializeModelsOnStartup(get, set as any).catch((e) => {
                console.error("[ChatStore] Model initialization failed:", e);
            });
        } catch (e) {
            console.error("[ChatStore] Failed to setup listeners:", e);
        } finally {
            isSettingUp = false;
        }
    },
    
    cleanupListeners: () => {
        listenerGenerationCounter++; // Invalidate pending setups
        isSettingUp = false; // Allow new setup after cleanup
        if (unlistenToken) { unlistenToken(); unlistenToken = undefined; }
        if (unlistenFinished) { unlistenFinished(); unlistenFinished = undefined; }
        if (unlistenChatError) { unlistenChatError(); unlistenChatError = undefined; }
        if (unlistenChatWarning) { unlistenChatWarning(); unlistenChatWarning = undefined; }
        if (unlistenModelSelected) { unlistenModelSelected(); unlistenModelSelected = undefined; }
        if (unlistenModelStateChanged) { unlistenModelStateChanged(); unlistenModelStateChanged = undefined; }
        if (unlistenToolBlocked) { unlistenToolBlocked(); unlistenToolBlocked = undefined; }
        if (unlistenChatSaved) { unlistenChatSaved(); unlistenChatSaved = undefined; }
        if (unlistenSidebarUpdate) { unlistenSidebarUpdate(); unlistenSidebarUpdate = undefined; }
        if (unlistenModelStuck) { unlistenModelStuck(); unlistenModelStuck = undefined; }
        if (unlistenModelFallback) { unlistenModelFallback(); unlistenModelFallback = undefined; }
        if (unlistenChatNotice) { unlistenChatNotice(); unlistenChatNotice = undefined; }
        if (unlistenToolCallsPending) { unlistenToolCallsPending(); unlistenToolCallsPending = undefined; }
        if (unlistenToolExecuting) { unlistenToolExecuting(); unlistenToolExecuting = undefined; }
        if (unlistenToolHeartbeat) { unlistenToolHeartbeat(); unlistenToolHeartbeat = undefined; }
        if (unlistenToolResult) { unlistenToolResult(); unlistenToolResult = undefined; }
        if (unlistenToolLoopFinished) { unlistenToolLoopFinished(); unlistenToolLoopFinished = undefined; }
        if (unlistenSystemPrompt) { unlistenSystemPrompt(); unlistenSystemPrompt = undefined; }
        if (unlistenDownloadProgress) { unlistenDownloadProgress(); unlistenDownloadProgress = undefined; }
        if (unlistenLoadComplete) { unlistenLoadComplete(); unlistenLoadComplete = undefined; }
        if (unlistenRagProgress) { unlistenRagProgress(); unlistenRagProgress = undefined; }
        if (unlistenEmbeddingInit) { unlistenEmbeddingInit(); unlistenEmbeddingInit = undefined; }
        if (unlistenServiceStopStarted) { unlistenServiceStopStarted(); unlistenServiceStopStarted = undefined; }
        if (unlistenServiceStopComplete) { unlistenServiceStopComplete(); unlistenServiceStopComplete = undefined; }
        if (unlistenServiceStartStarted) { unlistenServiceStartStarted(); unlistenServiceStartStarted = undefined; }
        if (unlistenServiceStartComplete) { unlistenServiceStartComplete(); unlistenServiceStartComplete = undefined; }
        if (unlistenServiceRestartStarted) { unlistenServiceRestartStarted(); unlistenServiceRestartStarted = undefined; }
        if (unlistenServiceRestartComplete) { unlistenServiceRestartComplete(); unlistenServiceRestartComplete = undefined; }
        if (unlistenChatStreamStatus) { unlistenChatStreamStatus(); unlistenChatStreamStatus = undefined; }
        if (unlistenEpRegistration) { unlistenEpRegistration(); unlistenEpRegistration = undefined; }
        if (unlistenGpuAssessment) { unlistenGpuAssessment(); unlistenGpuAssessment = undefined; }
        if (unlistenDownloadStarted) { unlistenDownloadStarted(); unlistenDownloadStarted = undefined; }
        if (unlistenToolboxDownload) { unlistenToolboxDownload(); unlistenToolboxDownload = undefined; }
        if (unlistenAvailableModelsChanged) { unlistenAvailableModelsChanged(); unlistenAvailableModelsChanged = undefined; }
        if (unlistenStartupProgress) { unlistenStartupProgress(); unlistenStartupProgress = undefined; }
        
        set({ isListening: false } as any);
        console.log('[ChatStore] Listeners cleaned up');
    },
});
