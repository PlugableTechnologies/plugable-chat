import type { RagChunk } from '../../../store/chat-store';
import { StatusRow } from '../StatusRow';

interface RagContextBlockProps {
    chunks: RagChunk[];
}

/** Status line listing the document chunks used as context; expands to the chunks. */
export const RagContextBlock = ({ chunks }: RagContextBlockProps) => {
    if (!chunks || chunks.length === 0) return null;

    const uniqueFiles = [...new Set(chunks.map(c => c.source_file))];

    return (
        <StatusRow
            label={`${chunks.length} document chunk${chunks.length !== 1 ? 's' : ''} used`}
            details={[`${uniqueFiles.length} file${uniqueFiles.length !== 1 ? 's' : ''}`]}
        >
            <div className="space-y-2">
                {chunks.map((chunk, idx) => (
                    <div key={chunk.id || idx}>
                        <details>
                            <summary className="cursor-pointer text-gray-700" title={chunk.source_file}>
                                {chunk.source_file.split(/[\\/]/).pop()} · passage {chunk.chunk_index + 1}
                            </summary>
                            <p className="mt-0.5 whitespace-pre-wrap text-gray-700">{chunk.content}</p>
                        </details>
                    </div>
                ))}
            </div>
        </StatusRow>
    );
};
