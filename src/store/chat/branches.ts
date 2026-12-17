// Keep links separate so older builds can still open both complete transcripts.
interface Branch {
    child: string;
    parent: string;
    position: number;
}
const key = 'chat.branches.v1';

export function branchLinks(): Branch[] {
    try {
        const value: unknown = JSON.parse(localStorage.getItem(key) || '[]');
        return Array.isArray(value) ? value.filter(b => typeof b?.child === 'string' &&
            typeof b.parent === 'string' && b.child !== b.parent &&
            !b.child.startsWith('temporary-') && !b.parent.startsWith('temporary-') &&
            Number.isSafeInteger(b.position) && b.position >= 0) : [];
    } catch { return []; }
}

export function recordBranch(child: string, parent: string, position: number) {
    if (!child || !parent || child === parent || [child,parent].some(id => id.startsWith('temporary-'))) return;
    const links = branchLinks().filter(b => b.child !== child);
    try { localStorage.setItem(key, JSON.stringify([...links, {child, parent, position}])); }
    catch { /* The transcripts remain accessible from history. */ }
}

export function forgetBranch(id: string) {
    try { localStorage.setItem(key, JSON.stringify(branchLinks().filter(b => b.child !== id && b.parent !== id))); }
    catch { /* Navigation also filters out missing chats. */ }
}
