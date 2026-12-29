import type { StateCreator } from 'zustand';
import { invoke } from '../../../lib/api';
import type { Message, OperationStatus } from '../types';

// Streaming slice needs to interact with operation status and message slices
interface StreamingSliceDeps {
    operationStatus: OperationStatus | null;
    chatMessages: Message[];
}

export interface StreamingSlice {
    // Active streaming state
    assistantStreamingActive: boolean;
    setAssistantStreamingActive: (streaming: boolean) => void;
    lastStreamActivityTs: number | null;
    setLastStreamActivityTs: (ts: number) => void;
    
    // Per-chat streaming tracking (streaming continues to original chat on switch)
    streamingChatId: string | null;
    streamingMessages: Message[]; // Messages for the streaming chat (if different from current)
    setStreamingChatId: (id: string | null) => void;
    
    // Stop generation
    stopActiveChatGeneration: () => Promise<void>;
}

export const createStreamingSlice: StateCreator<
    StreamingSlice & StreamingSliceDeps,
    [],
    [],
    StreamingSlice
> = (set) => ({
    // Active streaming state
    assistantStreamingActive: false,
    setAssistantStreamingActive: (assistantStreamingActive) => set({ assistantStreamingActive }),
    lastStreamActivityTs: null,
    setLastStreamActivityTs: (ts) => set({ lastStreamActivityTs: ts }),
    
    // Per-chat streaming tracking
    streamingChatId: null,
    streamingMessages: [],
    setStreamingChatId: (id) => set({ streamingChatId: id }),
    
    stopActiveChatGeneration: async () => {
        console.log('[ChatStore] 🛑 STOP BUTTON PRESSED by user');

        set({
            assistantStreamingActive: false,
            streamingChatId: null,
            lastStreamActivityTs: Date.now(),
            operationStatus: null,  // it still says the model is being waited for
        });

        try {
            // Cancel the stream - this signals both the agentic loop AND the FoundryActor to stop
            await invoke('cancel_generation');
        } catch (e) {
            console.error('[ChatStore] ❌ Stop failed:', e);
        }
    },
});
