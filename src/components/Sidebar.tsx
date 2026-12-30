import { useChatStore } from '../store/chat-store';
import { useSettingsStore } from '../store/settings-store';
import { useEffect, useState, useRef } from 'react';
import { MoreHorizontal, Pin, Trash, Edit, MessageSquare, Plus, Search, Loader2, Settings } from 'lucide-react';
import { isChatRunning, stashStreamingOnLeave } from '../store/chat/streaming-buffer';

type SidebarProps = {
    className?: string;
};

// ChatItem props type
type ChatItemProps = {
    chat: any;
    isActive: boolean;
    isRunning: boolean;
    isEditing: boolean;
    isMenuOpen: boolean;
    editTitle: string;
    menuRef: React.RefObject<HTMLDivElement | null>;
    onLoadChat: (id: string) => void;
    onMenuToggle: (id: string | null) => void;
    onEditTitleChange: (title: string) => void;
    onRenameSubmit: (id: string) => void;
    onStartEdit: (id: string, title: string) => void;
    onTogglePin: (id: string) => void;
    onDelete: (id: string) => Promise<void>;
};

// Extracted ChatItem component - stable identity across parent re-renders
function ChatItem({
    chat,
    isActive,
    isRunning,
    isEditing,
    isMenuOpen,
    editTitle,
    menuRef,
    onLoadChat,
    onMenuToggle,
    onEditTitleChange,
    onRenameSubmit,
    onStartEdit,
    onTogglePin,
    onDelete,
}: ChatItemProps) {
    return (
        <div
            className={`chat-list-item group relative flex items-center gap-2 px-3 py-2 rounded-lg cursor-pointer transition-all text-sm border border-transparent
                ${isActive ? 'bg-gray-200 text-gray-900 font-medium' : 'text-gray-700 hover:bg-gray-100'}
            `}
            onClick={() => !isEditing && onLoadChat(chat.id)}
            onContextMenu={(e) => {
                // App menu (Rename / Pin / Delete) instead of the webview's native one
                e.preventDefault();
                e.stopPropagation();
                onMenuToggle(chat.id);
            }}
        >
            <MessageSquare size={16} className={`shrink-0 ${isActive ? 'text-gray-900' : 'text-gray-500'}`} />

            {isEditing ? (
                <input
                    autoFocus
                    type="text"
                    value={editTitle}
                    onChange={(e) => onEditTitleChange(e.target.value)}
                    onBlur={() => onRenameSubmit(chat.id)}
                    onKeyDown={(e) => e.key === 'Enter' && onRenameSubmit(chat.id)}
                    onClick={(e) => e.stopPropagation()}
                    className="flex-1 bg-white border border-gray-300 rounded px-1 py-0.5 text-sm focus:outline-none focus:border-blue-500"
                />
            ) : (
                <button className="truncate flex-1 text-left">{chat.title || "Untitled Chat"}</button>
            )}

            {isRunning && (
                <Loader2 size={12} className="chat-running-indicator shrink-0 animate-spin text-blue-500" aria-label="Response in progress" />
            )}

            {/* Menu Button and Dropdown - wrapped in ref for click-outside detection */}
            <div 
                ref={isMenuOpen ? menuRef : undefined}
                className={`absolute right-2 opacity-0 group-hover:opacity-100 focus-within:opacity-100 transition-opacity ${isMenuOpen ? 'opacity-100' : ''}`}
            >
                <button
                    onClick={(e) => {
                        e.stopPropagation();
                        onMenuToggle(isMenuOpen ? null : chat.id);
                    }}
                    aria-label={'Options for ' + (chat.title || 'Untitled Chat')}
                    onMouseDown={(e) => e.stopPropagation()}
                    className="p-1 hover:bg-gray-300 rounded text-gray-500 hover:text-gray-900"
                >
                    <MoreHorizontal size={14} />
                </button>

                {/* Dropdown Menu */}
                {isMenuOpen && (
                    <div
                        className="absolute right-0 top-full mt-1 w-32 bg-white border border-gray-200 rounded-lg shadow-lg z-50 py-1 flex flex-col"
                        onClick={(e) => e.stopPropagation()}
                        onMouseDown={(e) => e.stopPropagation()}
                    >
                        <button
                            onClick={() => {
                                onStartEdit(chat.id, chat.title);
                                onMenuToggle(null);
                            }}
                            className="flex items-center gap-2 px-3 py-2 text-xs text-gray-700 hover:bg-gray-100 w-full text-left"
                        >
                            <Edit size={12} /> Rename
                        </button>
                        <button
                            onClick={() => {
                                onTogglePin(chat.id);
                                onMenuToggle(null);
                            }}
                            className="flex items-center gap-2 px-3 py-2 text-xs text-gray-700 hover:bg-gray-100 w-full text-left"
                        >
                            <Pin size={12} /> {chat.pinned ? 'Unpin' : 'Pin'}
                        </button>
                        <div className="h-px bg-gray-100 my-1"></div>
                        <button
                            disabled={isRunning}
                            onClick={async (e) => {
                                e.stopPropagation();
                                e.preventDefault();
                                await onDelete(chat.id);
                                onMenuToggle(null);
                            }}
                            className="flex items-center gap-2 px-3 py-2 text-xs text-red-600 hover:bg-red-50 w-full text-left"
                        >
                            <Trash size={12} /> Delete
                        </button>
                    </div>
                )}
            </div>
        </div>
    );
}

export function Sidebar({ className = "" }: SidebarProps) {
    const {
        history, fetchHistory, loadChat, deleteChat, renameChat, togglePin, currentChatId,
        relevanceResults, relevanceSearchModeLabel, isSearchingRelevance, chatInputValue, streamingChatId, assistantStreamingActive
    } = useChatStore();

    const [editingId, setEditingId] = useState<string | null>(null);
    const [editTitle, setEditTitle] = useState("");
    const [menuOpenId, setMenuOpenId] = useState<string | null>(null);
    const menuRef = useRef<HTMLDivElement | null>(null);

    useEffect(() => {
        console.log('[Sidebar] Component mounted, fetching history...');
        fetchHistory();
    }, []);

    // Log when history changes
    useEffect(() => {
        console.log(`[Sidebar] History updated: ${history.length} chats`, 
            history.map(c => ({ id: c.id.slice(0, 8), title: c.title })));
    }, [history]);

    // Close menu when clicking outside
    useEffect(() => {
        const handleClickOutside = (event: MouseEvent) => {
            if (menuRef.current && !menuRef.current.contains(event.target as Node)) {
                setMenuOpenId(null);
            }
        };
        document.addEventListener('mousedown', handleClickOutside);
        return () => document.removeEventListener('mousedown', handleClickOutside);
    }, []);

    const handleRenameSubmit = async (id: string) => {
        if (editTitle.trim()) {
            await renameChat(id, editTitle);
        }
        setEditingId(null);
    };

    const [pendingDelete, setPendingDelete] = useState<string | null>(null);
    const [search, setSearch] = useState('');
    const [showArchive, setShowArchive] = useState(false);
    const [archive, setArchive] = useState<string[]>(() => {
        try {
            const value = JSON.parse(localStorage.getItem('archivedChats') || '[]');
            return Array.isArray(value) ? value : [];
        } catch { return []; }
    });
    const toggleArchive = (id: string) => {
        const next = archive.includes(id) ? archive.filter(key => key !== id) : [...archive, id];
        localStorage.setItem('archivedChats', JSON.stringify(next));
        setArchive(next);
        setMenuOpenId(null);
    };
    const [trash, setTrash] = useState<string[]>(() => {
        try {
            const saved = JSON.parse(localStorage.getItem('chat.trash') || '[]');
            return Array.isArray(saved) ? saved.filter(id => typeof id === 'string') : [];
        } catch { return []; }
    });
    const [trashOpen, showTrash] = useState(false);
    const [undoId, setUndoId] = useState<string>();
    const changeTrash = (id: string, remove: boolean) => {
        const next = remove ? trash.filter(key => key !== id) : [...trash, id];
        try { localStorage.setItem('chat.trash', JSON.stringify(next)); }
        catch {
            useChatStore.setState({backendError:'Could not update Trash. Check local storage.'});
            return;
        }
        if (!remove && id === currentChatId) {
            const state = useChatStore.getState();
            const stash = stashStreamingOnLeave(state, null);
            if (stash) useChatStore.setState(stash);
            state.setCurrentChatId(null);
            useChatStore.setState({chatMessages:[]});
        }
        setTrash(next);
        setUndoId(remove ? undefined : id);
    };
    const handleDelete = async (id: string) => {
        if (id === streamingChatId) return;
        if (!trash.includes(id)) {
            changeTrash(id, false);
            setMenuOpenId(null);
            return;
        }
        setPendingDelete(id);
        setMenuOpenId(null);
    };

    const handleStartEdit = (id: string, title: string) => {
        setEditTitle(title);
        setEditingId(id);
    };

    // Use relevance results if available (user is typing), otherwise use normal history
    const isShowingRelevance =
        relevanceResults !== null && chatInputValue.trim().length >= 3;
    const displayChats = (isShowingRelevance && !search && !showArchive ? relevanceResults : history)
        .filter(c => !trash.includes(c.id) && archive.includes(c.id) === showArchive &&
            (c.title + ' ' + c.preview).toLowerCase().includes(search.trim().toLowerCase()));
    
    // The lists can name chats this history no longer has; count only the ones the user can open.
    const trashed = history.filter(c => trash.includes(c.id));
    const archivedCount = history.filter(c => archive.includes(c.id) && !trash.includes(c.id)).length;

    const pinnedChats = displayChats.filter(c => c.pinned);
    const recentChats = displayChats.filter(c => !c.pinned);

    return (
        <div className={`sidebar-layout text-gray-900 flex flex-col h-full w-full font-sans text-sm ${className}`} style={{ backgroundColor: '#e5e7eb' }}>
            {/* Scrollable Content - History */}
            <div className="sidebar-scroll-region flex-1 overflow-y-auto scrollbar-hide px-3 pt-4">
                {/* New Chat Button */}
                <button
                    onClick={() => {
                        // Use setCurrentChatId(null) which clears all per-chat attachments:
                        // databases, tools, documents - matching ChatGPT/Claude behavior
                        const store = useChatStore.getState();
                        // Keep the running chat's live messages reachable (same as loadChat)
                        const stash = stashStreamingOnLeave(store, null);
                        if (stash) useChatStore.setState(stash as any);
                        store.setCurrentChatId(null);
                        useChatStore.setState({
                            chatMessages: [],
                        });
                    }}
                    className="sidebar-new-chat-button inline-flex items-center gap-2 text-gray-600 hover:text-gray-900 transition-colors px-3 py-1.5 rounded-full group text-xs font-semibold uppercase tracking-wide self-start"
                    style={{ marginBottom: '24px' }}
                >
                    <Plus size={16} className="text-gray-500 group-hover:text-gray-700" />
                    <span>New Chat</span>
                </button>

                <button className="sidebar-temporary-button text-xs block px-3 pb-4" disabled={assistantStreamingActive || !!streamingChatId}
                    onClick={() => {
                        const store = useChatStore.getState();
                        store.setCurrentChatId(null);
                        useChatStore.setState({ currentChatId: 'temporary-' + crypto.randomUUID(), chatMessages: [], chatInputValue: '' });
                    }}>Temporary chat</button>
                <input type="search" className="sidebar-search w-full rounded-lg px-3 py-2 mb-2 bg-white" aria-label="Search chats" placeholder="Search chats" value={search} onChange={e => setSearch(e.target.value)} />
                <button className="sidebar-archive mb-4 text-xs" onClick={() => setShowArchive(!showArchive)}>{showArchive ? 'Back to chats' : 'Archived (' + archivedCount + ')'}</button>
                {currentChatId && !currentChatId.startsWith("temporary-") && <button className="ml-3 text-xs" onClick={() => toggleArchive(currentChatId)}>{archive.includes(currentChatId) ? 'Unarchive chat' : 'Archive chat'}</button>}
                {undoId && <div role="status" className="text-xs mb-2">Moved to Trash. <button className="underline" onClick={() => changeTrash(undoId, true)}>Undo</button></div>}
                {trashed.length > 0 && <button className="text-xs block mb-2" aria-expanded={trashOpen} onClick={() => showTrash(!trashOpen)}>Trash ({trashed.length})</button>}
                {trashOpen && trashed.length > 0 && <div className="mb-3 text-xs">
                    Chats stay on this device until permanently deleted.
                    {trashed.map(c => <div className="my-2" key={c.id}>
                        <div className="truncate">{c.title}</div>
                        <button className="underline mr-2" onClick={() => changeTrash(c.id, true)}>Restore</button>
                        <button disabled={streamingChatId === c.id} className="underline" onClick={() => handleDelete(c.id)}>Delete forever</button>
                    </div>)}
                </div>}
                {pendingDelete && <div role="alert" className="mb-3 bg-white rounded-lg p-3">
                    Delete {history.find(c => c.id === pendingDelete)?.title || 'this chat'} permanently?
                    <div className="flex gap-3 mt-2">
                        <button onClick={() => setPendingDelete(null)}>Cancel</button>
                        <button className="text-red-700" disabled={streamingChatId === pendingDelete} onClick={async () => {
                            await deleteChat(pendingDelete);
                            if (!useChatStore.getState().history.some(c => c.id === pendingDelete)) {
                                changeTrash(pendingDelete, true);
                                if (archive.includes(pendingDelete)) toggleArchive(pendingDelete);
                            }
                            setPendingDelete(null);
                        }}>Delete permanently</button>
                    </div>
                </div>}
                {/* Pinned Section */}
                {pinnedChats.length > 0 && (
                    <div className="sidebar-pinned-section" style={{ paddingBottom: '24px' }}>
                        <div className="text-xs font-semibold text-gray-500 mb-2 px-3 uppercase tracking-wider flex items-center gap-2">
                            <Pin size={10} /> Pinned
                        </div>
                        <div className="space-y-0.5">
                            {pinnedChats.map((chat) => (
                                <ChatItem
                                    key={chat.id}
                                    chat={chat}
                                    isActive={chat.id === currentChatId}
                                    isRunning={isChatRunning(chat.id, streamingChatId, assistantStreamingActive)}
                                    isEditing={editingId === chat.id}
                                    isMenuOpen={menuOpenId === chat.id}
                                    editTitle={editTitle}
                                    menuRef={menuRef}
                                    onLoadChat={loadChat}
                                    onMenuToggle={setMenuOpenId}
                                    onEditTitleChange={setEditTitle}
                                    onRenameSubmit={handleRenameSubmit}
                                    onStartEdit={handleStartEdit}
                                    onTogglePin={togglePin}
                                    onDelete={handleDelete}
                                />
                            ))}
                        </div>
                    </div>
                )}

                {/* Chat History Section */}
                <div className="sidebar-history-section mb-8">
                    {isShowingRelevance && (
                        <div className="text-xs font-semibold text-gray-500 mb-2 px-3 uppercase tracking-wider flex items-center gap-2">
                            <Search size={10} />
                            <span>Relevant</span>
                            {isSearchingRelevance && <Loader2 size={10} className="animate-spin" />}
                        </div>
                    )}
                    {isShowingRelevance && relevanceSearchModeLabel && (
                        <div className="sidebar-search-mode-label text-xs text-amber-700 mb-2 px-3" data-testid="sidebar-search-mode-label">
                            {relevanceSearchModeLabel}
                        </div>
                    )}
                    <div className="space-y-0.5">
                        {recentChats.length === 0 ? (
                            <div className="px-3 text-sm text-gray-400 italic py-2">
                                {isShowingRelevance || search.trim() ? "No matching chats" : showArchive ? "No archived chats" : "No history yet"}
                            </div>
                        ) : (
                            recentChats.map((chat) => (
                                <ChatItem
                                    key={chat.id}
                                    chat={chat}
                                    isActive={chat.id === currentChatId}
                                    isRunning={isChatRunning(chat.id, streamingChatId, assistantStreamingActive)}
                                    isEditing={editingId === chat.id}
                                    isMenuOpen={menuOpenId === chat.id}
                                    editTitle={editTitle}
                                    menuRef={menuRef}
                                    onLoadChat={loadChat}
                                    onMenuToggle={setMenuOpenId}
                                    onEditTitleChange={setEditTitle}
                                    onRenameSubmit={handleRenameSubmit}
                                    onStartEdit={handleStartEdit}
                                    onTogglePin={togglePin}
                                    onDelete={handleDelete}
                                />
                            ))
                        )}
                    </div>
                </div>
            </div>

            {/* Bottom Actions */}
            <div className="sidebar-footer p-3 border-t border-gray-300">
                <button className="sidebar-sources-button w-full text-left rounded-lg hover:bg-gray-200 px-3 py-2 text-sm"
                    onClick={() => { const store = useSettingsStore.getState(); store.setActiveTab('sources'); store.openSettings(); }}>Sources</button>
                <button
                    onClick={() => useSettingsStore.getState().openSettings()}
                    className="sidebar-settings-button flex items-center gap-2 w-full px-3 py-2 text-sm text-gray-600 hover:text-gray-900 hover:bg-gray-200 rounded-lg transition-colors"
                >
                    <Settings size={16} />
                    <span>Settings</span>
                </button>
            </div>
        </div>
    )
}
