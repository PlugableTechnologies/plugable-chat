import { useDisplay } from '../../display';
import type { StateCreator } from 'zustand';
import { invoke } from '../../../lib/api';
import type { 
    CachedModel, 
    ModelInfo, 
    ModelStateData, 
    ReasoningEffort, 
    OperationStatus,
    Message,
} from '../types';
import { parseFoundryModelStateEvent } from '../helpers';
import { setModelSucceeded } from '../model-switch';
import { isDownloadPending } from '../downloads';
import { MODEL_FETCH_MAX_RETRIES, MODEL_FETCH_INITIAL_DELAY_MS } from '../constants';

// Module-level state for model fetching
let modelFetchPromise: Promise<void> | null = null;
let modelFetchRetryTimer: ReturnType<typeof setTimeout> | null = null;

// Dependencies from other slices
interface ModelSliceDeps {
    operationStatus: OperationStatus | null;
    currentChatId: string | null;
    chatMessages: Message[];
    // For clearing attachments on model switch
    attachedDatabaseTables: any[];
    attachedTools: any[];
    attachedPaths: string[];
    ragIndexedFiles: string[];
    ragChunkCount: number;
}

export interface ModelSlice {
    // Model state machine (deterministic sync with backend)
    modelState: ModelStateData;
    isModelReady: boolean;
    fetchModelState: () => Promise<void>;
    
    // Available models
    availableModels: string[];
    cachedModels: CachedModel[];
    modelInfo: ModelInfo[];
    currentModel: string;
    /** Model the open chat was saved with, while it differs from `currentModel` (see model-switch.ts). */
    openChatModel: string | null;
    isConnecting: boolean;
    hasFetchedCachedModels: boolean;
    reasoningEffort: ReasoningEffort;
    
    // Model operations
    fetchModels: () => Promise<void>;
    retryConnection: () => Promise<void>;
    fetchCachedModels: () => Promise<void>;
    fetchModelInfo: () => Promise<void>;
    setModel: (model: string) => Promise<void>;
    loadModel: (modelName: string) => Promise<void>;
    /** Tracked download: always ends as done, error or cancelled. Resolves true on success. */
    downloadModel: (modelName: string, label?: string) => Promise<boolean>;
    getLoadedModels: () => Promise<string[]>;
    setReasoningEffort: (effort: ReasoningEffort) => void;
    
    // Launch overrides (from CLI)
    launchOverridesLoaded: boolean;
    launchModelOverride: string | null;
    launchInitialPrompt: string | null;
    launchQueuedPrompts: string[];
    /** --same-chat: queued prompts continue the current chat instead of starting a new one */
    launchSameChat: boolean;
    launchPromptApplied: boolean;
    /** --direct-tool "server - tool": the launch prompts go to this MCP tool, not the model */
    launchDirectToolLabel: string | null;
    /** The tool launchDirectToolLabel resolved to (or a guess from the label when no server offers it) */
    launchDirectToolRef: { server_id: string; tool_name: string } | null;
    /** --open-settings: the Settings tab to open at launch */
    launchOpenSettingsTab: string | null;
    /** --select-tool "server - tool": preselect it in the Model / Tool drop-down */
    launchSelectToolLabel: string | null;
    markLaunchPromptApplied: () => void;
    loadLaunchOverrides: () => Promise<void>;
    
    // Foundry service management
    reloadFoundry: () => Promise<void>;
}

export const createModelSlice: StateCreator<
    ModelSlice & ModelSliceDeps,
    [],
    [],
    ModelSlice
> = (set, get) => ({
    // Model state machine (deterministic sync with backend)
    modelState: { state: 'initializing' } as ModelStateData,
    isModelReady: false,
    fetchModelState: async () => {
        try {
            console.log('[ChatStore] Fetching model state from backend...');
            const state = await invoke<any>('get_model_state');
            console.log('[ChatStore] Raw model state from backend:', JSON.stringify(state));
            const parsed = parseFoundryModelStateEvent({ state, timestamp: Date.now() });
            console.log('[ChatStore] Parsed model state:', JSON.stringify(parsed));
            set({
                modelState: parsed,
                isModelReady: parsed.state === 'ready',
            });
            console.log('[ChatStore] ✅ Model state updated to:', parsed.state);
        } catch (e: any) {
            console.error('[ChatStore] ❌ Failed to fetch model state:', e);
            // Don't update state on error - keep existing
        }
    },

    // Available models
    availableModels: [],
    cachedModels: [],
    modelInfo: [],
    currentModel: 'Loading...',
    openChatModel: null,
    isConnecting: false,
    hasFetchedCachedModels: false,
    reasoningEffort: 'low',
    
    fetchModels: async () => {
        if (modelFetchPromise) {
            return modelFetchPromise;
        }

        // Clear any pending retry
        if (modelFetchRetryTimer) {
            clearTimeout(modelFetchRetryTimer);
            modelFetchRetryTimer = null;
        }

        set({ isConnecting: true });

        modelFetchPromise = (async () => {
            let retryCount = 0;
            let delay = MODEL_FETCH_INITIAL_DELAY_MS;
            let lastConnectionError: string | null = null;

            // Returns: 'success' | 'empty' | 'error'
            const attemptFetch = async (): Promise<'success' | 'empty' | 'error'> => {
                try {
                    console.log(`[ChatStore] Fetching models (attempt ${retryCount + 1}/${MODEL_FETCH_MAX_RETRIES})...`);
                    const models = await invoke<string[]>('get_models');
                    
                    if (models.length > 0) {
                        set({ availableModels: models, backendError: null, isConnecting: false } as any);
                        if (get().currentModel === 'Loading...' || get().currentModel === 'Unavailable') {
                            set({ currentModel: models[0] });
                        }
                        console.log(`[ChatStore] Successfully fetched ${models.length} model(s)`);
                        return 'success';
                    } else {
                        // Connection succeeded, but no models available - this is NOT a connection error
                        console.log("[ChatStore] Connected to Foundry, but no models available");
                        return 'empty';
                    }
                } catch (e: any) {
                    console.error(`[ChatStore] Fetch models attempt ${retryCount + 1} failed:`, e);
                    lastConnectionError = e.message || String(e);
                    return 'error';
                }
            };

            // Initial attempt
            const initialResult = await attemptFetch();
            if (initialResult === 'success') {
                return;
            }
            if (initialResult === 'empty') {
                // Connected but no models - don't retry, just set empty state
                console.log("[ChatStore] Foundry connected but no models - download required");
                set({ availableModels: [], backendError: null, isConnecting: false, currentModel: 'No models' } as any);
                return;
            }

            // Only retry on actual connection errors
            while (retryCount < MODEL_FETCH_MAX_RETRIES - 1) {
                retryCount++;
                console.log(`[ChatStore] Retrying in ${delay}ms...`);
                
                await new Promise(resolve => {
                    modelFetchRetryTimer = setTimeout(resolve, delay);
                });
                modelFetchRetryTimer = null;

                const result = await attemptFetch();
                if (result === 'success') {
                    return;
                }
                if (result === 'empty') {
                    // Connected now - no need to keep retrying
                    console.log("[ChatStore] Foundry connected but no models - download required");
                    set({ availableModels: [], backendError: null, isConnecting: false, currentModel: 'No models' } as any);
                    return;
                }

                // Exponential backoff with max of 10 seconds
                delay = Math.min(delay * 1.5, 10000);
            }

            // All retries failed with actual connection errors
            console.error(`[ChatStore] Failed to connect to Foundry after ${MODEL_FETCH_MAX_RETRIES} attempts`);
            set({ 
                backendError: `Failed to connect to Foundry. Please ensure Foundry is running and try again.${lastConnectionError ? ` (${lastConnectionError})` : ''}`,
                currentModel: 'Unavailable',
                isConnecting: false
            } as any);
        })();

        try {
            await modelFetchPromise;
        } finally {
            modelFetchPromise = null;
        }
    },
    
    retryConnection: async () => {
        // Reset state and try again
        set({ currentModel: 'Loading...', backendError: null } as any);
        await get().fetchModels();
    },
    
    fetchCachedModels: async () => {
        try {
            console.log('[ChatStore] Fetching cached models...');
            const cached = await invoke<CachedModel[]>('get_cached_models');
            set({ cachedModels: cached, hasFetchedCachedModels: true });
            console.log(`[ChatStore] Found ${cached.length} cached model(s)`);
        } catch (e: any) {
            console.error('[ChatStore] Failed to fetch cached models:', e);
            // Still mark as fetched so we don't block forever
            set({ hasFetchedCachedModels: true });
        }
    },
    
    fetchModelInfo: async () => {
        try {
            console.log('[ChatStore] Fetching model info with capabilities...');
            const info = await invoke<ModelInfo[]>('get_model_info');
            set({ modelInfo: info });
            console.log(`[ChatStore] Found ${info.length} model(s) with capabilities:`, 
                info.map(m => `${m.id}: toolCalling=${m.tool_calling}`).join(', '));
        } catch (e: any) {
            console.error('[ChatStore] Failed to fetch model info:', e);
        }
    },
    
    setModel: async (model) => {
        // Delegate to loadModel which handles UI feedback and persistence
        await get().loadModel(model);
    },
    
    loadModel: async (modelName: string) => {
        const state = get();
        if (state.currentModel === modelName) {
            console.log('[ChatStore] Model already active:', modelName);
            return;
        }

        console.log('[ChatStore] Loading model:', modelName);
        
        // The open chat stays: its thread, attachments and RAG context do not depend on the model,
        // and the next message is saved on the chat with the new model (shouldEndChatOnModelSwitch).

        set({
            operationStatus: {
                type: 'loading',
                message: `Loading ${modelName} into VRAM...`,
                startTime: Date.now(),
            },
            statusBarDismissed: false,
        } as any);
        try {
            // Use set_model which BOTH loads the model AND persists to settings
            // This ensures the selection survives app restart
            const answer = await invoke<boolean>('set_model', { model: modelName });
            if (!setModelSucceeded(answer)) {
                throw new Error('the model engine could not load it');
            }
            set({
                operationStatus: {
                    type: 'loading',
                    message: `${modelName} loaded successfully`,
                    completed: true,
                    startTime: Date.now(),
                },
                currentModel: modelName,
            } as any);
            console.log('[ChatStore] Model loaded and persisted to settings:', modelName);
            // Auto-dismiss after 3 seconds
            setTimeout(() => {
                const currentState = get();
                if (currentState.operationStatus?.completed) {
                    set({ operationStatus: null } as any);
                }
            }, 3000);
        } catch (e: any) {
            console.error('[ChatStore] Failed to load model:', e);
            set({
                operationStatus: {
                    type: 'loading',
                    message: `Failed to load ${modelName}: ${e.message || e}`,
                    startTime: Date.now(),
                },
                backendError: `Failed to load model: ${e.message || e}`,
            } as any);
        }
    },

    downloadModel: async (modelName: string, label?: string) => {
        const store = get() as any;
        // The same model is already queued or running; a second click must not start a twin.
        if (isDownloadPending(store.downloads?.[modelName])) return false;
        console.log('[ChatStore] Downloading model:', modelName);
        store.dispatchDownload({ type: 'start', id: modelName, label });
        try {
            await invoke('download_model', { modelName });
            store.dispatchDownload({ type: 'done', id: modelName });
        } catch (e: any) {
            const message = String(e?.message ?? e);
            console.error('[ChatStore] Failed to download model:', message);
            // A user cancel removes the row; any other failure keeps it with a Retry button.
            store.dispatchDownload({ type: 'error', id: modelName, message });
            return false;
        }
        await get().fetchCachedModels();
        // After download, auto-load if no model is currently loaded
        if (get().currentModel === 'No models') {
            await get().loadModel(modelName);
        }
        return true;
    },
    
    getLoadedModels: async () => {
        try {
            const models = await invoke<string[]>('get_loaded_models');
            return models;
        } catch (e: any) {
            console.error('[ChatStore] Failed to get loaded models:', e);
            return [];
        }
    },
    
    setReasoningEffort: (effort: ReasoningEffort) => set({ reasoningEffort: effort }),
    
    // Launch overrides (from CLI)
    launchOverridesLoaded: false,
    launchModelOverride: null,
    launchInitialPrompt: null,
    launchQueuedPrompts: [],
    launchSameChat: false,
    launchPromptApplied: false,
    launchDirectToolLabel: null,
    launchDirectToolRef: null,
    launchOpenSettingsTab: null,
    launchSelectToolLabel: null,
    markLaunchPromptApplied: () => set({ launchPromptApplied: true }),
    loadLaunchOverrides: async () => {
        if (get().launchOverridesLoaded) return;
        try {
            const payload = await invoke<{ developer_mode?: boolean; theme?: "light" | "dark" | "system"; model?: string | null; initial_prompt?: string | null; queued_prompts?: string[] | null; same_chat?: boolean | null; direct_tool?: string | null; open_settings?: string | null; select_tool?: string | null }>('get_launch_overrides');
            useDisplay.getState().applyLaunch(payload ?? {});
            set({
                launchOverridesLoaded: true,
                launchModelOverride: payload?.model ?? null,
                launchInitialPrompt: payload?.initial_prompt ?? null,
                launchQueuedPrompts: payload?.queued_prompts ?? [],
                launchSameChat: payload?.same_chat ?? false,
                launchDirectToolLabel: payload?.direct_tool ?? null,
                launchOpenSettingsTab: payload?.open_settings ?? null,
                launchSelectToolLabel: payload?.select_tool ?? null,
            });
            console.log('[ChatStore] Launch overrides loaded:', payload);
        } catch (e: any) {
            console.error('[ChatStore] Failed to load launch overrides:', e);
            // Mark as loaded to avoid retry loops
            set({ launchOverridesLoaded: true });
        }
    },
    
    // Foundry service management
    reloadFoundry: async () => {
        console.log('[ChatStore] 🔄 Reloading Foundry service...');
        set({
            operationStatus: {
                type: 'reloading',
                message: 'Restarting Foundry service...',
                startTime: Date.now(),
            },
            statusBarDismissed: false,
        } as any);
        try {
            await invoke('reload_foundry');
            console.log('[ChatStore] ✅ Reload request sent to backend (waiting for restart events)');
        } catch (e) {
            console.error('[ChatStore] ❌ Failed to request Foundry restart:', e);
            set({
                operationStatus: {
                    type: 'reloading',
                    message: `Failed to restart Foundry service: ${ (e as any)?.message || e }`,
                    startTime: Date.now(),
                },
            } as any);
            setTimeout(() => {
                const currentState = get();
                if (currentState.operationStatus?.type === 'reloading' && !currentState.operationStatus?.completed) {
                    set({ operationStatus: null } as any);
                }
            }, 10000);
        }
    },
});
