import { scalarDiscrepancy } from '../utils/answer-check';
import { useDisplay } from '../../../store/display';
import { memo, useMemo, useCallback, type JSX } from 'react';
import { parseMessageContent } from '../../../lib/response-parser';
import type { Message } from '../../../store/chat-store';
import { parseSqlQueryResult, stripHarmonyTokens, stripOpenAITokens } from '../utils';
import { ThinkingIndicator } from '../indicators';
import { RagContextBlock, CodeExecutionBlock } from '../rag';
import { ToolProcessingBlock, InlineToolCallResult, SqlResultTable } from '../tools';
import { MarkdownContent } from '../markdown';
import { StatusRow } from '../StatusRow';
import { showEndedEarlyNote, showNoAnswerNote, showOrphanToolCall, toolCallName } from '../utils/assistant-display';

export interface AssistantMessageProps {
    message: Message;
    isLastMessage: boolean;
    thinkingStartTime: number | null;
    toolProcessingStartTime: number | null;
    previousSystemPromptText?: string | null;
    isStreaming?: boolean;
}

// Models report a lookup either inside their text or beside it; both must show the rows, chart and CSV export.
const ToolCallWithTable = ({ call }: { call: NonNullable<Message['toolCalls']>[number] }) => {
    const sqlResult = call.tool === 'sql_select' && !call.isError ? parseSqlQueryResult(call.result) : null;
    if (!sqlResult?.success || sqlResult.columns.length === 0) return <InlineToolCallResult call={call} />;
    return (
        <div className="sql-tool-call-group">
            <InlineToolCallResult call={call} />
            <SqlResultTable sqlResult={sqlResult} />
        </div>
    );
};

export const AssistantMessage = memo(function AssistantMessage({
    message,
    isLastMessage,
    thinkingStartTime,
    toolProcessingStartTime,
    previousSystemPromptText,
    isStreaming = false,
}: AssistantMessageProps) {
    const toolCalls = message.toolCalls || [];
    // The last message is still being worked on while a stream, the reasoning indicator or a tool run is up.
    const turnInProgress =
        isStreaming || (isLastMessage && (thinkingStartTime !== null || toolProcessingStartTime !== null));
    const developer = useDisplay(s => s.developer);
    const parsedParts = useMemo(() => {
        const first = message.content.trimStart();
        if (!developer && !first.includes('</think>') &&
            (first.startsWith('Thinking Process:') || (isStreaming && 'Thinking Process:'.startsWith(first)))) {
            return [{ type: 'think' as const, content: '' }];
        }
        return parseMessageContent(message.content);
    }, [message.content, developer, isStreaming]);
    const textParts = useMemo(() => parsedParts.filter((p) => p.type === 'text'), [parsedParts]);
    const toolCallParts = useMemo(() => parsedParts.filter((p) => p.type === 'tool_call'), [parsedParts]);
    const pythonToolCalls = useMemo(
        () => toolCalls.filter((call) => call.tool === 'python_execution'),
        [toolCalls]
    );
    const hasPythonToolCalls = pythonToolCalls.length > 0;
    const toolCallPartIndices = useMemo(
        () => parsedParts.map((p, idx) => (p.type === 'tool_call' ? idx : -1)).filter((idx) => idx !== -1),
        [parsedParts]
    );
    const lastThinkIndex = useMemo(
        () => parsedParts.reduce((last, part, idx) => (part.type === 'think' ? idx : last), -1),
        [parsedParts]
    );
    const hasAnyText = useMemo(
        () => textParts.some((part) => part.content.trim().length > 0),
        [textParts]
    );
    const isCodeOnlyBlock = useCallback((text: string) => {
        const trimmed = text.trim();
        return /^```[\s\S]*```$/.test(trimmed);
    }, []);
    const textAllCodeOnly = useMemo(
        () => textParts.length > 0 && textParts.every((part) => isCodeOnlyBlock(part.content)),
        [textParts, isCodeOnlyBlock]
    );
    const discrepancy = useMemo(() => turnInProgress ? undefined :
        scalarDiscrepancy(toolCalls, textParts.map(p => p.content).join(' ')), [turnInProgress, toolCalls, textParts]);
    const hasVisibleText = hasAnyText && !textAllCodeOnly;
    const shouldInlineFallbackToolCalls = toolCalls.length > toolCallPartIndices.length;
    const fallbackInsertAfter = shouldInlineFallbackToolCalls
        ? toolCallPartIndices.length > 0
            ? toolCallPartIndices[toolCallPartIndices.length - 1]
            : lastThinkIndex !== -1
                ? lastThinkIndex
                : parsedParts.length > 0
                    ? 0
                    : -1
        : -1;
    const latestCodeExecutionStdout = useMemo(
        () =>
            message.codeExecutions
                ?.slice()
                .reverse()
                .find((exec) => exec.stdout && exec.stdout.trim().length > 0)
                ?.stdout.trim(),
        [message.codeExecutions]
    );
    const latestPythonStdout = useMemo(
        () =>
            pythonToolCalls
                .slice()
                .reverse()
                // Only show successful python output in the main chat area
                // Errors stay in the tool accordion for the model to retry
                .find((call) => !call.isError && call.result && call.result.trim().length > 0)
                ?.result.trim(),
        [pythonToolCalls]
    );
    const latestNonPythonToolResult = useMemo(
        () =>
            toolCalls
                .slice()
                .reverse()
                // Only show successful tool results as fallback answers
                // Errors stay in the tool accordion for the model to retry
                // Exclude sql_select - SQL results are already rendered as a table in renderedParts
                .find((call) =>
                    call.tool !== 'python_execution' &&
                    call.tool !== 'sql_select' &&
                    !call.isError &&
                    call.result &&
                    call.result.trim().length > 0
                )
                ?.result.trim(),
        [toolCalls]
    );
    const pythonOutputToShow = latestPythonStdout || latestCodeExecutionStdout || '';
    const fallbackAnswer = !hasVisibleText ? latestNonPythonToolResult || '' : '';
    const showSystemPromptAccordion = useMemo(() => {
        const prompt = message.systemPromptText;
        if (!prompt || !prompt.trim()) return false;
        return prompt !== previousSystemPromptText;
    }, [message.systemPromptText, previousSystemPromptText]);
    const systemPromptLength = message.systemPromptText?.length || 0;
    const renderedParts = useMemo(() => {
        let toolCallIndex = 0;
        const nodes: JSX.Element[] = [];

        parsedParts.forEach((part, idx) => {
            if (part.type === 'think') {
                if (!developer) return;
                nodes.push(
                    <StatusRow key={`think-${idx}`} label="Reasoning">
                        <div className="whitespace-pre-wrap italic">{part.content || 'Thinking...'}</div>
                    </StatusRow>
                );
                return;
            }

            if (part.type === 'tool_call') {
                const toolCallRecord = toolCalls[toolCallIndex];
                if (toolCallRecord) {
                    nodes.push(<ToolCallWithTable key={`toolcall-${toolCallRecord.id}`} call={toolCallRecord} />);
                    toolCallIndex++;
                } else if (showOrphanToolCall(turnInProgress, false)) {
                    // Saved without a result (the app stopped first): say a call was made, not nothing.
                    nodes.push(
                        <StatusRow key={`orphan-call-${idx}`} label={`Tool call: ${toolCallName(part.content)}`} details={['no result was saved']} />
                    );
                }
                return;
            }

            // Skip rendering text when Python tool calls will show outputs separately
            if (!hasPythonToolCalls) {
                nodes.push(
                    <MarkdownContent
                        key={`text-${idx}`}
                        content={part.content}
                        isStreaming={isStreaming && idx === parsedParts.length - 1}
                    />
                );
            }

            if (shouldInlineFallbackToolCalls && idx === fallbackInsertAfter && toolCallIndex < toolCalls.length) {
                for (; toolCallIndex < toolCalls.length; toolCallIndex++) {
                    const call = toolCalls[toolCallIndex];
                    nodes.push(
                        <ToolCallWithTable key={`toolcall-fallback-${call.id}`} call={call} />
                    );
                }
            }
        });

        if (shouldInlineFallbackToolCalls && parsedParts.length === 0 && toolCalls.length > 0) {
            toolCalls.forEach((call) => {
                nodes.push(<ToolCallWithTable key={`toolcall-fallback-${call.id}`} call={call} />);
            });
        }

        return nodes;
    }, [developer, parsedParts, toolCalls, hasPythonToolCalls, fallbackInsertAfter, shouldInlineFallbackToolCalls, isStreaming, turnInProgress]);

    const hasThinkOnly = useMemo(() => {
        const hasThink = parsedParts.some((p) => p.type === 'think');
        const textHasMeaning = textParts.some((p) => p.content.trim());
        return hasThink && !textHasMeaning;
    }, [parsedParts, textParts]);

    const hasToolOnly = useMemo(() => {
        const hasTool = toolCallParts.length > 0;
        const textHasMeaning = textParts.some((p) => p.content.trim());
        return hasTool && !textHasMeaning;
    }, [toolCallParts, textParts]);

    const finished = {
        hasThink: parsedParts.some((p) => p.type === 'think'),
        hasMeaningfulText: hasAnyText,
        hasToolCallParts: toolCallParts.length > 0,
        toolRecordCount: toolCalls.length,
        inProgress: turnInProgress,
    };

    return (
        <>
            {developer && showSystemPromptAccordion && message.systemPromptText && (
                <StatusRow label="System prompt" details={[message.model, `${systemPromptLength} chars`]}>
                    <button
                        onClick={() => message.systemPromptText && navigator.clipboard?.writeText(message.systemPromptText)}
                        className="mb-1 text-gray-400 underline hover:text-gray-600"
                    >
                        Copy
                    </button>
                    <MarkdownContent content={message.systemPromptText} className="!text-xs !leading-5" />
                </StatusRow>
            )}
            {message.ragChunks && message.ragChunks.length > 0 && (
                <RagContextBlock chunks={message.ragChunks} />
            )}
            {renderedParts}
            {discrepancy !== undefined && <p role="status" className="rounded-lg bg-amber-50 p-2 text-sm text-amber-900">
                The query returned <strong>{discrepancy}</strong>. The answer uses different numbers. Check the result before relying on it.
            </p>}
            {showNoAnswerNote(finished) && (
                <StatusRow label="No answer was produced" details={['ask again to retry']} tone="error" />
            )}
            {showEndedEarlyNote(finished) && !message.codeExecutions?.length && (
                <p role="status" className="text-sm text-gray-600">No answer: this was stopped, or a tool was declined, before one was written.</p>
            )}
            {(pythonOutputToShow || fallbackAnswer) && (
                <MarkdownContent
                    content={stripHarmonyTokens(stripOpenAITokens(pythonOutputToShow || fallbackAnswer))}
                    className="mt-2"
                />
            )}
            {thinkingStartTime && isLastMessage && hasThinkOnly && (
                <ThinkingIndicator startTime={thinkingStartTime} />
            )}
            {/* Only show processing block if we don't have results yet */}
            {toolProcessingStartTime && isLastMessage && hasToolOnly && toolCalls.length === 0 && (
                <ToolProcessingBlock content={message.content} startTime={toolProcessingStartTime} />
            )}
            {message.codeExecutions && message.codeExecutions.length > 0 && (
                <CodeExecutionBlock executions={message.codeExecutions} />
            )}
        </>
    );
});
