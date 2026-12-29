import { branchLinks, recordBranch } from '../../store/chat/branches';
import { readDraft, writeDraft, rememberPaths, savedPaths } from '../../store/chat/drafts';
import { useDisplay } from '../../store/display';
import { useEffect, useRef, useState, useCallback, useMemo } from 'react';
import {
    useChatStore,
    getModelStateMessage,
    generateClientChatIdentifier,
    deriveChatTitleFromPrompt,
    deriveChatPreviewFromMessage
} from '../../store/chat-store';
import { useSettingsStore } from '../../store/settings-store';
import { chatModelNotice } from '../../store/chat/model-switch';
import { StatusBar, StreamingWarningBar, ModelStateBar, StartupStateBar, SearchUnavailableChip } from '../StatusBar';
import { invoke, listen } from '../../lib/api';
import { getVisibleContent, hasOnlyThinkContent, hasOnlyToolCallContent } from '../../lib/response-parser';

// Helper to log to backend terminal for debugging
const logToBackend = (message: string) => {
    if (useDisplay.getState().developer) invoke('log_to_terminal', { message }).catch(() => {});
};

// Sub-components
import { SearchingIndicator, ToolExecutionIndicator } from './indicators';
import { AssistantMessage } from './messages';
import { ToolApprovalDialog } from './tools';
import { RagFilePills, AttachedTablePills, AttachedToolPills, TabularFilePills } from './attachments';
import { InputBar } from './input';
import { inputDisabledReason } from '../../store/chat/input-disabled-reason';
import { DatabaseAttachmentModal, ToolAttachmentModal } from './modals';
import { buildChatHistory } from './utils/history';
import { isToolResultMessage, toolResultView } from './utils/tool-result-message';
import { StatusRow } from './StatusRow';

/**
 * Main ChatArea component - orchestrates chat UI
 */
export function ChatArea() {
    const {
        chatMessages,
        chatInputValue,
        setChatInputValue,
        appendChatMessage,
        assistantStreamingActive,
        setAssistantStreamingActive,
        stopActiveChatGeneration,
        currentChatId, history: savedChats, loadChat,
        reasoningEffort,
        triggerRelevanceSearch, clearRelevanceSearch, isConnecting,
        // RAG state
        attachedPaths, ragIndexedFiles, isIndexingRag,
        addAttachment, searchRagContext, clearRagContext, removeRagFile,
        // Attachment state
        attachedDatabaseTables, attachedTools, attachedTabularFiles,
        removeAttachedTable, removeAttachedTool, removeTabularFile,
        clearAttachedTables, clearAttachedTools,
        addTabularFile,
        // Always-on state (synced from settings)
        alwaysOnTools, alwaysOnTables, alwaysOnRagPaths, syncAlwaysOnFromSettings,
        // Tool execution state
        pendingToolApproval, toolExecution, approveCurrentToolCall, rejectCurrentToolCall,
        // Streaming state
        streamingChatId,
        // Model state machine (deterministic sync with backend)
        modelState, isModelReady,
        // Model chosen vs the model the open chat was saved with
        currentModel, openChatModel, loadModel,
        // Inputs for the reason the input is disabled
        downloads, operations
    } = useChatStore();

    const { settings, openSettings, setActiveTab } = useSettingsStore();

    // Check if streaming is active in a different chat (input should be blocked)
    const temporary = currentChatId?.startsWith('temporary-') ?? false;
    const isStreamingInOtherChat = streamingChatId !== null && streamingChatId !== currentChatId;
    
    // A tool chosen in the model drop-down is called directly, so the local model's state does not matter to it.
    const activeDirectTool = useChatStore((s) => s.getActiveDirectTool());
    // Model state blocking: block prompts when model is not ready (loading, switching, etc.)
    const isModelBlocking = !isModelReady && !activeDirectTool;
    const inputBlockReason = inputDisabledReason({
        streamingInOtherChat: isStreamingInOtherChat,
        isModelReady: isModelReady || !!activeDirectTool,
        modelState,
        downloads,
        operations,
        nowMs: Date.now(),
    });
    const textareaRef = useRef<HTMLTextAreaElement>(null);
    const messagesEndRef = useRef<HTMLDivElement>(null);
    const [thinkingStartTime, setThinkingStartTime] = useState<number | null>(null);
    const [toolProcessingStartTime, setToolProcessingStartTime] = useState<number | null>(null);
    // Local RAG state for UI (controlled directly, not from store)
    const [ragStartTime, setRagStartTime] = useState<number | null>(null);
    const [ragStage, setRagStage] = useState<'indexing' | 'searching'>('indexing');
    const [isRagProcessing, setIsRagProcessing] = useState(false);

    // Per-chat attachment modal state
    const [dbModalOpen, setDbModalOpen] = useState(false);
    const [toolModalOpen, setToolModalOpen] = useState(false);

    // Mutual exclusivity
    const hasRagAttachments = attachedPaths.length > 0 || ragIndexedFiles.length > 0;
    const hasDbAttachments = attachedDatabaseTables.length > 0;
    const filesDisabled = hasDbAttachments;
    const dbDisabled = hasRagAttachments || attachedTabularFiles.length > 0;
    const [pendingFiles, reviewFiles] = useState<string[]>([]);
    const [fileNotice, showFileNotice] = useState('');
    useEffect(() => {
        reviewFiles(savedPaths(currentChatId));
        showFileNotice('');
    }, [currentChatId]);
    useEffect(() => {
        const files = [...ragIndexedFiles, ...attachedTabularFiles.map(f => f.filePath)];
        if (files.length) {
            rememberPaths(currentChatId, files);
            reviewFiles([]);
        }
    }, [currentChatId, ragIndexedFiles, attachedTabularFiles]);
    useEffect(() => {
        const stop = listen<{paths:string[]}>('tauri://drag-drop', ({payload}) => {
            if (!useSettingsStore.getState().isSettingsOpen && Array.isArray(payload?.paths))
                reviewFiles([...new Set(payload.paths)]);
        });
        return () => { void stop.then(remove => remove()).catch(() => {}); };
    }, []);
    const forgetPath = (path: string) => rememberPaths(currentChatId, savedPaths(currentChatId).filter(p => p !== path));

    // Follow mode: auto-scroll to bottom when true, stop when user scrolls up
    const scrollContainerRef = useRef<HTMLDivElement>(null);
    const [isFollowMode, setIsFollowMode] = useState(true);

    // Scroll handler to detect when user scrolls away from bottom
    const handleScroll = useCallback(() => {
        const container = scrollContainerRef.current;
        if (!container) return;
        const { scrollTop, scrollHeight, clientHeight } = container;
        const atBottom = scrollHeight - scrollTop - clientHeight < 50;
        setIsFollowMode(atBottom);
    }, []);

    // Sync always-on state from settings when component mounts or settings change
    useEffect(() => {
        syncAlwaysOnFromSettings();
    }, [settings, syncAlwaysOnFromSettings]);

    // Track when thinking phase starts
    useEffect(() => {
        const lastMessage = chatMessages[chatMessages.length - 1];
        const isThinkingOnly = lastMessage?.role === 'assistant' &&
            hasOnlyThinkContent(lastMessage.content) &&
            assistantStreamingActive;

        if (isThinkingOnly && !thinkingStartTime) {
            setThinkingStartTime(Date.now());
        } else if (!assistantStreamingActive || (lastMessage?.role === 'assistant' && !hasOnlyThinkContent(lastMessage.content))) {
            setThinkingStartTime(null);
        }
    }, [chatMessages, assistantStreamingActive, thinkingStartTime]);

    // Track when tool processing phase starts (only tool_call content, no visible text)
    useEffect(() => {
        const lastMessage = chatMessages[chatMessages.length - 1];
        const isToolProcessingOnly = lastMessage?.role === 'assistant' &&
            hasOnlyToolCallContent(lastMessage.content) &&
            assistantStreamingActive;

        if (isToolProcessingOnly && !toolProcessingStartTime) {
            setToolProcessingStartTime(Date.now());
        } else if (!assistantStreamingActive || (lastMessage?.role === 'assistant' && !hasOnlyToolCallContent(lastMessage.content))) {
            setToolProcessingStartTime(null);
        }
    }, [chatMessages, assistantStreamingActive, toolProcessingStartTime]);

    // Reset follow mode when switching chats
    useEffect(() => {
        setIsFollowMode(true);
    }, [currentChatId]);

    // Auto-scroll to bottom (only when in follow mode)
    useEffect(() => {
        if (isFollowMode) {
            messagesEndRef.current?.scrollIntoView({ behavior: 'smooth' });
        }
    }, [chatMessages, assistantStreamingActive, isFollowMode]);

    // Auto-resize textarea (ChatGPT-style: starts compact, grows as you type)
    useEffect(() => {
        if (textareaRef.current) {
            // Reset height to auto to get accurate scrollHeight
            textareaRef.current.style.height = 'auto';
            // Set height to scrollHeight, capped by CSS max-height
            const newHeight = Math.max(32, Math.min(textareaRef.current.scrollHeight, 200));
            textareaRef.current.style.height = `${newHeight}px`;
        }
    }, [chatInputValue]);

    // Trigger relevance search as user types (debounced in store)
    useEffect(() => {
        if (!temporary && chatInputValue.trim().length >= 3) {
            triggerRelevanceSearch(chatInputValue);
        } else {
            clearRelevanceSearch();
        }
    }, [temporary, chatInputValue, triggerRelevanceSearch, clearRelevanceSearch]);

    // Tabular file extensions that should be routed to Python analysis
    const TABULAR_EXTENSIONS = ['csv', 'tsv', 'xls', 'xlsx', 'xlsm', 'xlsb', 'ods'];

    const attachPaths = async (paths: string[]) => {
        if (filesDisabled || isIndexingRag || assistantStreamingActive) return;
        reviewFiles([]);
        for (const path of paths) {
            const state = useChatStore.getState();
            if (state.currentChatId !== currentChatId || state.attachedDatabaseTables.length) return;
            if (!path) continue;
            const ext = path.split('.').pop()?.toLowerCase() || '';
            if (TABULAR_EXTENSIONS.includes(ext)) await handleTabularFileAttachment(path);
            else await addAttachment(path);
        }
    };

    // Handle file selection via Tauri dialog
    const handleAttachFiles = async () => {
        try {
            const { open } = await import('@tauri-apps/plugin-dialog');
            const selected = await open({
                multiple: true,
                filters: [{
                    name: 'Documents',
                    extensions: ['txt', 'csv', 'tsv', 'md', 'json', 'pdf', 'docx', 'xls', 'xlsx']
                }]
            });
            if (selected) {
                const paths = Array.isArray(selected) ? selected : [selected];
                await attachPaths(paths);
            }
        } catch (e) {
            console.error('[ChatArea] Failed to open file dialog:', e);
        }
    };

    // Handle tabular file attachment (CSV, TSV, XLS, XLSX)
    const handleTabularFileAttachment = async (filePath: string) => {
        try {
            showFileNotice('Reading spreadsheet…');
            // Parse headers from backend
            const preview = await invoke<{
                file_path: string;
                file_name: string;
                headers: string[];
                row_count: number;
            }>('parse_tabular_headers', { filePath });
            
            if (useChatStore.getState().currentChatId !== currentChatId) return;
            showFileNotice('');
            // Add to store
            addTabularFile({
                filePath: preview.file_path,
                fileName: preview.file_name,
                headers: preview.headers,
                rowCount: preview.row_count,
                variableIndex: 0, // Will be reassigned by the store
            });

        } catch (e) {
            if (useChatStore.getState().currentChatId === currentChatId) showFileNotice('Cannot read spreadsheet. Check the file and try again.');
        }
    };

    // Handle folder selection via Tauri dialog
    const handleAttachFolder = async () => {
        try {
            const { open } = await import('@tauri-apps/plugin-dialog');
            const selected = await open({
                directory: true,
                multiple: false,
            });
            if (selected && typeof selected === 'string') {
                await addAttachment(selected);
            }
        } catch (e) {
            console.error('[ChatArea] Failed to open folder dialog:', e);
        }
    };

    // Handle database selection modal
    const handleAttachDatabase = () => {
        const hasConnectedDatabases = (settings?.database_toolbox?.sources || []).some(s => s.enabled);
        if (!hasConnectedDatabases) {
            setActiveTab('databases');
            openSettings();
        } else {
            setDbModalOpen(true);
        }
    };

    // Handle tool selection modal
    const handleAttachTool = () => {
        setToolModalOpen(true);
    };

    // Handle clearing attachments (also clears RAG context)
    const handleClearAttachments = async () => {
        rememberPaths(currentChatId, []);
        useChatStore.getState().clearTabularFiles();
        await clearRagContext();
        if (useChatStore.getState().currentChatId !== currentChatId) return;
        clearAttachedTables();
        clearAttachedTools();
    };

    const [linkRevision, updateLinks] = useState(0);
    const versions = useMemo(() => {
        if (!currentChatId || temporary) return [];
        const links = branchLinks();
        const parent = links.find(b => b.child === currentChatId);
        const related = links.filter(b => b.parent === currentChatId ||
            (parent && b.parent === parent.parent && b.position === parent.position));
        const children = new Set(related.map(b => b.child));
        return savedChats.filter(c => c.id !== currentChatId && (c.id === parent?.parent || children.has(c.id)))
            .map(c => ({ ...c, original: c.id === parent?.parent }));
    }, [savedChats, currentChatId, temporary, linkRevision]);
    const [branch, setBranch] = useState<{ source: string; end: number } | null>(null);
    const [copyStatus, setCopyStatus] = useState('');
    useEffect(() => { setBranch(null); setCopyStatus(''); }, [currentChatId]);
    const beginBranch = (end: number, question: string) => {
        if (!currentChatId) return;
        setBranch({ source: currentChatId, end });
        useChatStore.setState({ chatInputValue: question });
        textareaRef.current?.focus();
    };
    const visible = (m: typeof chatMessages[number]) => m.role === 'assistant' ? getVisibleContent(m.content) : m.content;
    const markdown = () => chatMessages.filter(m => !isToolResultMessage(m) && ['user','assistant'].includes(m.role))
        .map(m => {
            const files = m.ragChunks?.map(c => (c.source_file.split(/[\\/]/).pop() || 'File') + ' · passage ' + (c.chunk_index + 1)) ?? [];
            const tools = m.toolCalls?.map(t => t.server + ' / ' + t.tool) ?? [];
            const sources = [...new Set([...files, ...tools])];
            return '## ' + (m.role === 'user' ? 'You' : 'Assistant') + '\n\n' + visible(m)
                + (sources.length ? '\n\nSources · ' + sources.join(', ') : '');
        }).join('\n\n');
    const exportMarkdown = async () => {
        try {
            const saved = await invoke<boolean>('export_chat_content', { format: 'md', content: markdown() });
            setCopyStatus(saved ? 'Saved' : '');
        } catch (e) { setCopyStatus(String(e)); }
    };
    const copy = async (text: string) => {
        try { await navigator.clipboard.writeText(text); setCopyStatus('Copied'); }
        catch { setCopyStatus('Could not copy. Select the text and copy it manually.'); }
    };
    const handleSend = async () => {
        const text = chatInputValue;
        if (!text.trim()) return;
        const trimmedText = text.trim();

        const storeState = useChatStore.getState();
        const fork = branch?.source === currentChatId ? branch : null;
        const context = fork ? chatMessages.slice(0, fork.end) : chatMessages;
        const isNewChat = !currentChatId || !!fork;
        if (fork) {
            useChatStore.setState({ chatMessages: context });
            setBranch(null);
        } else writeDraft(currentChatId, '');
        const chatId = isNewChat ? (temporary ? 'temporary-' : '') + generateClientChatIdentifier() : currentChatId!;
        if (isNewChat) {
            if (!fork) rememberPaths(null, []);
            storeState.setCurrentChatId(chatId);
            if (storeState.currentModel === 'Loading...' && !activeDirectTool) {
                try {
                    await storeState.fetchModels();
                } catch (error) {
                    console.error('[ChatArea] Failed to refresh models before sending new chat:', error);
                }
            }
        }

        const existingSummary = storeState.history.find((chat) => chat.id === chatId);
        const derivedTitle = existingSummary?.title ?? deriveChatTitleFromPrompt(trimmedText);
        const preview = deriveChatPreviewFromMessage(trimmedText);
        const summaryScore = existingSummary?.score ?? 0;
        const summaryPinned = existingSummary?.pinned ?? false;

        // The chat is saved with the model it is sent with, so its "started with" notice ends here.
        useChatStore.setState({ openChatModel: null } as any);
        storeState.upsertHistoryEntry({
            id: chatId,
            title: derivedTitle,
            preview,
            score: summaryScore,
            pinned: summaryPinned,
            model: activeDirectTool ? existingSummary?.model : storeState.currentModel
        });

        // Add user message (show original text to user)
        appendChatMessage({
            id: Date.now().toString(),
            role: 'user',
            content: text,
            timestamp: Date.now(),
        });
        setChatInputValue('');
        clearRelevanceSearch(); // Clear relevance results when sending
        if (textareaRef.current) textareaRef.current.style.height = 'auto';
        setAssistantStreamingActive(true);
        storeState.setLastStreamActivityTs(Date.now());

        // Track which chat we're streaming to (for cross-chat switching)
        storeState.setStreamingChatId(chatId);

        // Show streaming status in status bar
        storeState.setOperationStatus({
            type: 'streaming',
            message: 'Generating response...',
            startTime: Date.now(),
        });

        // Add placeholder for assistant
        const assistantMsgId = (Date.now() + 1).toString();
        appendChatMessage({
            id: assistantMsgId,
            role: 'assistant',
            content: '',
            timestamp: Date.now(),
            model: activeDirectTool ? activeDirectTool.label : storeState.currentModel
        });
        
        // Log state after setup - check that assistant placeholder was added
        const afterState = useChatStore.getState();
        const lastMsg = afterState.chatMessages[afterState.chatMessages.length - 1];
        logToBackend(`[FRONTEND] 📤 handleSend setup complete | chatId=${chatId.slice(0,8)} | msgCount=${afterState.chatMessages.length} | lastRole=${lastMsg?.role} | streaming=${afterState.assistantStreamingActive}`);

        try {
            if (activeDirectTool) {
                // The tool answers on the same events a model turn does; the message goes to it as its one text field.
                // No RAG context or system prompt is built: no model reads them.
                const returnedChatId = await invoke<string>('call_mcp_tool_directly', {
                    chatId,
                    title: isNewChat ? derivedTitle : undefined,
                    message: text,
                    history: buildChatHistory(context),
                    serverId: activeDirectTool.server_id,
                    toolName: activeDirectTool.tool_name,
                });
                if (returnedChatId && returnedChatId !== chatId) {
                    storeState.setCurrentChatId(returnedChatId);
                }
                return;
            }

            // Check if we have RAG context to search (files are indexed immediately on attach)
            let messageToSend = text;
            const alwaysOnPaths = storeState.alwaysOnRagPaths;
            const hasRagContext = storeState.ragIndexedFiles.length > 0 || alwaysOnPaths.length > 0;

            if (hasRagContext) {
                console.log('[ChatArea] Searching RAG context with', storeState.ragIndexedFiles.length, 'indexed files');

                // Show RAG indicator
                setIsRagProcessing(true);
                setRagStartTime(Date.now());
                if (alwaysOnPaths.length > 0) {
                    setRagStage('indexing');
                    await storeState.indexAlwaysOnFiles(alwaysOnPaths);
                }
                setRagStage('searching');

                const allChunks = await searchRagContext(trimmedText, 10);
                // Entirely ignore rag results with a relevance score below 30%
                const relevantChunks = allChunks.filter(chunk => chunk.score >= 0.3);

                if (relevantChunks.length > 0) {
                    // Store chunks on the assistant message for display
                    useChatStore.setState((state) => {
                        const newMessages = [...state.chatMessages];
                        const lastIdx = newMessages.length - 1;
                        if (lastIdx >= 0 && newMessages[lastIdx].role === 'assistant') {
                            newMessages[lastIdx] = { ...newMessages[lastIdx], ragChunks: relevantChunks };
                        }
                        return { chatMessages: newMessages };
                    });

                    // Build context string for the model
                    const contextParts = relevantChunks.map((chunk, idx) =>
                        `[${idx + 1}] From "${chunk.source_file}" (relevance: ${(chunk.score * 100).toFixed(1)}%):\n${chunk.content}`
                    );
                    const contextString = contextParts.join('\n\n');

                    // Prepend context to the message
                    messageToSend = `Context from attached documents:\n\n${contextString}\n\n---\n\nUser question: ${text}`;
                    console.log('[ChatArea] Added', relevantChunks.length, 'chunks as context');
                }

                // Hide RAG indicator
                setIsRagProcessing(false);
                setRagStartTime(null);
            }

            // Fetch the exact system prompt that will be sent for this turn
            let systemPromptPreview: string | null = null;
            try {
                if (useDisplay.getState().developer) systemPromptPreview = await invoke<string>('get_system_prompt_preview', {
                    userPrompt: messageToSend,
                    attachedFiles: storeState.ragIndexedFiles,
                    attachedTables: storeState.attachedDatabaseTables.map(t => ({
                        source_id: t.sourceId,
                        table_fq_name: t.tableFqName,
                        column_count: t.columnCount,
                        schema_text: null
                    })),
                    attachedTools: storeState.attachedTools.map(t => t.key),
                    attachedTabularFiles: storeState.attachedTabularFiles.map(f => f.filePath),
                });
            } catch (e) {
                console.error('[ChatArea] Failed to fetch system prompt preview:', e);
            }

            if (systemPromptPreview) {
                useChatStore.setState((state) => {
                    const newMessages = [...state.chatMessages];
                    const lastIdx = newMessages.length - 1;
                    if (lastIdx >= 0 && newMessages[lastIdx].role === 'assistant') {
                        newMessages[lastIdx] = { ...newMessages[lastIdx], systemPromptText: systemPromptPreview };
                    }
                    return { chatMessages: newMessages };
                });
            }

            const history = buildChatHistory(context);
            // Call backend - streaming will trigger events
            // Frontend is source of truth for model selection
            logToBackend(`[FRONTEND] 📞 Calling backend chat command | chatId=${chatId.slice(0,8)} | historyLen=${history.length}`);
            const returnedChatId = await invoke<string>('chat', {
                chatId,
                title: isNewChat ? derivedTitle : undefined,
                message: messageToSend,
                history: history,
                reasoningEffort,
                model: storeState.currentModel,
                attachedFiles: storeState.ragIndexedFiles,
                attachedTables: storeState.attachedDatabaseTables.map(t => ({
                    source_id: t.sourceId,
                    table_fq_name: t.tableFqName,
                    column_count: t.columnCount,
                    schema_text: null
                })),
                attachedTools: storeState.attachedTools.map(t => t.key),
                attachedTabularFiles: storeState.attachedTabularFiles.map(f => f.filePath),
            });
            if (fork) {
                recordBranch(returnedChatId || chatId, fork.source, fork.end);
                updateLinks(n => n + 1);
            }
            logToBackend(`[FRONTEND] ✅ Backend chat command returned | returnedChatId=${returnedChatId?.slice(0,8)}`);

            if (returnedChatId && returnedChatId !== chatId) {
                storeState.setCurrentChatId(returnedChatId);
                storeState.upsertHistoryEntry({
                    id: returnedChatId,
                    title: derivedTitle,
                    preview,
                    score: summaryScore,
                    pinned: summaryPinned
                });
            }
        } catch (error) {
            console.error('[ChatArea] Failed to send message:', error);
            // Reset RAG state on error
            setIsRagProcessing(false);
            setRagStartTime(null);
            // Update the last message with error
            useChatStore.setState((state) => {
                const newMessages = [...state.chatMessages];
                const lastIdx = newMessages.length - 1;
                if (lastIdx >= 0) {
                    newMessages[lastIdx] = {
                        ...newMessages[lastIdx],
                        content: `Error: ${error}`
                    };
                }
                return { chatMessages: newMessages };
            });
            setAssistantStreamingActive(false);
        }
    };

    // "Retry" on a stopped turn puts the question back in the box and bumps retryRequestId; send it once per request.
    const retryRequestId = useChatStore((s) => s.retryRequestId);
    const lastHandledRetryId = useRef(0);
    useEffect(() => {
        if (retryRequestId === 0 || retryRequestId === lastHandledRetryId.current) return;
        if (assistantStreamingActive || !chatInputValue.trim()) return;
        lastHandledRetryId.current = retryRequestId;
        void handleSend();
        // eslint-disable-next-line react-hooks/exhaustive-deps
    }, [retryRequestId, chatInputValue, assistantStreamingActive]);

    const handleKeyDown = (e: React.KeyboardEvent) => {
        if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing && !assistantStreamingActive) {
            e.preventDefault();
            handleSend();
        }
    };

    return (
        <div id="chat-area" data-testid="chat-area" data-state={assistantStreamingActive ? 'streaming' : 'idle'} className="chat-area h-full w-full flex flex-col text-gray-800 font-sans relative overflow-hidden">
            {/* Status Bar for model operations */}
            <StatusBar />

            {/* Startup state bar for initialization progress */}
            <StartupStateBar />
            <SearchUnavailableChip />

            {/* Model state bar for blocking states (loading, switching, etc.) */}
            <ModelStateBar />

            {versions.length > 0 && <nav aria-label="Conversation versions" className="flex gap-3 px-4 py-2 text-xs overflow-x-auto">
                {versions.map((chat, index) => <button className="underline whitespace-nowrap" key={chat.id}
                    onClick={() => void loadChat(chat.id)}>{chat.original ? 'Original' : 'Branch ' + (index + 1)} · {chat.title}</button>)}
            </nav>}

            {/* Warning when streaming in another chat */}
            <StreamingWarningBar />

            {temporary && <p role="status" className="text-center text-sm bg-blue-50 p-2">Temporary chat · Excluded from chat history and search. Connected services can still receive data.</p>}
            {activeDirectTool && <p className="text-center text-sm p-2 bg-amber-50">Messages go directly to {activeDirectTool.label}. The local model will not read them.</p>}
            {/* Scrollable Messages Area - takes all remaining space */}
            <div ref={scrollContainerRef} onScroll={handleScroll} className="chat-scroll-region flex-1 min-h-0 w-full overflow-y-auto flex flex-col px-4 sm:px-6 pt-6 pb-6">
                {chatMessages.length === 0 ? (
                    <div className="chat-empty-state flex-1 flex flex-col items-center justify-center px-6">
                        <div className="chat-empty-copy mb-8 text-center">
                            <h1 className="chat-empty-title text-2xl font-bold text-gray-900">
                                {isConnecting ? "Setting up local AI…" :
                                 isModelBlocking ? getModelStateMessage(modelState) :
                                 "How can I help?"}
                            </h1>
                            <div className="chat-starters mt-6 flex flex-wrap justify-center gap-2 text-sm">
                                <button className="rounded-xl border px-4 py-3" onClick={() => textareaRef.current?.focus()}>Ask a question</button>
                                <button className="rounded-xl border px-4 py-3" disabled={filesDisabled} onClick={handleAttachFiles}>Analyze a file</button>
                                <button className="rounded-xl border px-4 py-3" onClick={() => { setActiveTab('sources'); openSettings(); }}>Connect data</button>
                                <button className="rounded-xl border px-4 py-3" onClick={() => { setActiveTab('databases'); openSettings(); }}>Try sample data</button>
                            </div>
                            {isModelBlocking && <p className="mt-4 text-sm">You can draft a question or connect data while the model loads.</p>}
                        </div>
                    </div>
                ) : (
                    <div className="chat-thread w-full max-w-none space-y-1 py-0">
                        {chatMessages.map((m, idx) => {
                            const previousAssistantSystemPrompt =
                                chatMessages
                                    .slice(0, idx)
                                    .reverse()
                                    .find((prev) => prev.role === 'assistant' && prev.systemPromptText)?.systemPromptText || null;
                            return (
                                <div key={m.id} className={`chat-message-row flex w-full ${m.role === 'user' && !isToolResultMessage(m) ? 'justify-end' : 'justify-start'}`}>
                                    <div
                                        data-testid={`chat-bubble-${m.role}`}
                                        data-message-id={m.id}
                                        className={`
                                    chat-bubble relative w-full max-w-none rounded-2xl px-5 py-1.5 text-[15px] leading-6
                                    ${m.role === 'user' && !isToolResultMessage(m)
                                                ? 'chat-bubble-user bg-gray-100 text-gray-900'
                                                : 'chat-bubble-assistant bg-transparent text-gray-900'
                                            }
                                `}
                                    >
                                        <div className="chat-message-content prose prose-slate max-w-none break-words text-gray-900">
                                            {m.role === 'assistant' ? (
                                                <AssistantMessage
                                                    message={m}
                                                    isLastMessage={m.role === 'assistant' && chatMessages[chatMessages.length - 1]?.id === m.id}
                                                    thinkingStartTime={thinkingStartTime}
                                                    toolProcessingStartTime={toolProcessingStartTime}
                                                    previousSystemPromptText={previousAssistantSystemPrompt}
                                                    isStreaming={assistantStreamingActive && chatMessages[chatMessages.length - 1]?.id === m.id}
                                                />
                                            ) : isToolResultMessage(m) ? (
                                                <StatusRow label="Tool result" tone={toolResultView(m).isError ? 'error' : 'neutral'}>
                                                    <div className="whitespace-pre-wrap text-xs">{toolResultView(m).body}</div>
                                                </StatusRow>
                                            ) : (
                                                <div className="whitespace-pre-wrap">{m.content}</div>
                                            )}
                                        </div>
                                        {!isToolResultMessage(m) && (m.role === 'user' || m.role === 'assistant') && !assistantStreamingActive && currentChatId &&
                                            <div className="chat-message-actions flex flex-wrap gap-3 text-xs text-gray-600 py-1">
                                                {visible(m) && <button onClick={() => copy(visible(m))}>Copy</button>}
                                                {m.role === 'user' && <button onClick={() => beginBranch(idx, m.content)}>Edit in new chat</button>}
                                                {m.role === 'assistant' && <>
                                                    <button onClick={() => beginBranch(idx + 1, '')}>Branch here</button>
                                                    {idx > 0 && chatMessages[idx - 1].role === 'user' && !isToolResultMessage(chatMessages[idx - 1]) &&
                                                        <button onClick={() => beginBranch(idx - 1, chatMessages[idx - 1].content)}>Regenerate</button>}
                                                </>}
                                            </div>}
                                    </div>
                                </div>
                            );
                        })}
                        {assistantStreamingActive && chatMessages[chatMessages.length - 1]?.role !== 'assistant' && (
                            <div className="flex w-full justify-start">
                                <div className="rounded-2xl px-5 py-2">
                                    <div className="flex gap-1.5">
                                        <div className="w-1.5 h-1.5 bg-gray-400 rounded-full animate-bounce" style={{ animationDelay: '0ms' }} />
                                        <div className="w-1.5 h-1.5 bg-gray-400 rounded-full animate-bounce" style={{ animationDelay: '150ms' }} />
                                        <div className="w-1.5 h-1.5 bg-gray-400 rounded-full animate-bounce" style={{ animationDelay: '300ms' }} />
                                    </div>
                                </div>
                            </div>
                        )}
                        <div ref={messagesEndRef} />
                    </div>
                )}
            </div>

            {/* RAG Searching Indicator */}
            {isRagProcessing && ragStartTime && (
                <div className="flex-shrink-0 px-4 sm:px-6">
                    <div className="max-w-[900px] mx-auto">
                        <SearchingIndicator startTime={ragStartTime} stage={ragStage} />
                    </div>
                </div>
            )}

            {/* Tool Execution Indicator */}
            {toolExecution.currentTool && (
                <div className="flex-shrink-0 px-4 sm:px-6">
                    <div className="max-w-[900px] mx-auto">
                        <ToolExecutionIndicator
                            server={toolExecution.currentTool.server}
                            tool={toolExecution.currentTool.tool}
                        />
                    </div>
                </div>
            )}

            {/* Tool Approval Dialog */}
            {pendingToolApproval && (
                <div className="flex-shrink-0 px-4 sm:px-6">
                    <div className="max-w-[900px] mx-auto">
                        <ToolApprovalDialog
                            calls={pendingToolApproval.calls}
                            onApprove={approveCurrentToolCall}
                            onReject={rejectCurrentToolCall}
                        />
                    </div>
                </div>
            )}

            {/* Attachment Modals */}
            <DatabaseAttachmentModal
                isOpen={dbModalOpen}
                onClose={() => setDbModalOpen(false)}
                chatPrompt={chatInputValue}
            />
            <ToolAttachmentModal
                isOpen={toolModalOpen}
                onClose={() => setToolModalOpen(false)}
            />

            {/* Notice: this chat was saved with another model than the one selected */}
            {(() => {
                const savedModel = chatModelNotice(openChatModel, currentModel);
                if (!savedModel) return null;
                return (
                    <div className="flex-shrink-0 px-4 sm:px-6" data-testid="chat-model-notice">
                        <div className="max-w-[900px] mx-auto text-xs text-gray-500 flex items-center gap-2 py-1">
                            <span>This chat started with {savedModel}. New replies use {currentModel}.</span>
                            <button
                                type="button"
                                className="underline hover:text-gray-700"
                                onClick={() => { void loadModel(savedModel); }}
                            >
                                Use {savedModel}
                            </button>
                        </div>
                    </div>
                );
            })()}

            {fileNotice && <p role="status" className="text-center text-sm">{fileNotice}</p>}
            {pendingFiles.length > 0 && <div className="mx-auto text-sm max-w-full p-2">
                <div className="max-h-24 overflow-auto break-all">{pendingFiles.map(p => <div key={p}>{p}</div>)}</div>
                <button className="underline mr-3" disabled={filesDisabled || isIndexingRag || assistantStreamingActive}
                    onClick={() => attachPaths(pendingFiles)}>Review and attach files</button>
                <button onClick={() => { reviewFiles([]); rememberPaths(currentChatId, []); }}>Dismiss</button>
            </div>}
            {(filesDisabled || dbDisabled) && <p className="text-center text-sm">
                {filesDisabled ? 'Remove tables to attach documents.' : 'Remove documents to attach tables.'}
                <button className="ml-2 underline" onClick={() => {
                    if (filesDisabled) clearAttachedTables();
                    else {
                        rememberPaths(currentChatId, []);
                        useChatStore.getState().clearTabularFiles();
                        void clearRagContext();
                    }
                }}>Remove and switch</button>
            </p>}
            {/* Fixed Input Area at Bottom */}
            <div className="chat-input-section flex-shrink-0 mt-1 pb-4">
                {/* Attachment Pills */}
                <div className="chat-input-pill-row px-2 sm:px-6">
                    <RagFilePills
                        files={ragIndexedFiles}
                        alwaysOnPaths={alwaysOnRagPaths}
                        onRemove={path => { forgetPath(path); void removeRagFile(path); }}
                        isIndexing={isIndexingRag}
                    />
                    <AttachedTablePills
                        tables={attachedDatabaseTables}
                        alwaysOnTables={alwaysOnTables}
                        onRemove={removeAttachedTable}
                    />
                    <AttachedToolPills
                        tools={attachedTools}
                        alwaysOnTools={alwaysOnTools}
                        onRemove={removeAttachedTool}
                    />
                    <TabularFilePills
                        files={attachedTabularFiles}
                        onRemove={path => { forgetPath(path); removeTabularFile(path); }}
                    />
                </div>
                {chatMessages.length > 0 && <div className="chat-transcript-actions flex flex-wrap gap-3 justify-center text-xs mb-2">
                    <button onClick={() => copy(markdown())}>Copy as Markdown</button>
                    <button onClick={exportMarkdown}>Export Markdown</button>
                    <button onClick={() => window.print()}>Print</button>
                    <span role="status">{copyStatus}</span>
                    {branch && <span>Send to start a new chat from this point. <button className="underline" onClick={() => {
                        setBranch(null); useChatStore.setState({ chatInputValue: readDraft(currentChatId) });
                    }}>Cancel</button></span>}
                </div>}
                <div className="chat-input-bar-row px-2 sm:px-6">
                    <InputBar
                        className=""
                        input={chatInputValue}
                        setInput={branch ? value => useChatStore.setState({ chatInputValue: value }) : setChatInputValue}
                        handleSend={handleSend}
                        handleStop={stopActiveChatGeneration}
                        handleKeyDown={handleKeyDown}
                        textareaRef={textareaRef}
                        isLoading={assistantStreamingActive}
                        attachedCount={attachedPaths.length + ragIndexedFiles.length + attachedDatabaseTables.length + attachedTools.length + attachedTabularFiles.length}
                        onAttachFiles={handleAttachFiles}
                        onAttachFolder={handleAttachFolder}
                        onAttachDatabase={handleAttachDatabase}
                        onAttachTool={handleAttachTool}
                        onClearAttachments={handleClearAttachments}
                        filesDisabled={filesDisabled}
                        dbDisabled={dbDisabled}
                        disabled={isStreamingInOtherChat || isModelBlocking}
                        disabledPlaceholder={inputBlockReason?.placeholder}
                    />
                </div>
            </div>
        </div>
    );
}
