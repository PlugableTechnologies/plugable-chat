// A storage failure must never stop typing or sending.
export function readDraft(id: string | null) {
    try { return localStorage.getItem('draft:' + (id ?? 'new')) ?? ''; }
    catch { return ''; }
}

export function writeDraft(id: string | null, text: string) {
    if (id?.startsWith('temporary-')) return;
    const key = 'draft:' + (id ?? 'new');
    try {
        if (text) localStorage.setItem(key, text);
        else localStorage.removeItem(key);
    } catch { /* The live composer still holds the draft. */ }
}

export function savedPaths(id: string | null): string[] {
    if (id?.startsWith('temporary-')) return [];
    try {
        const value = JSON.parse(localStorage.getItem('draft-files:' + (id ?? 'new')) || '[]');
        return Array.isArray(value) ? value.filter(p => typeof p === 'string' && p) : [];
    } catch { return []; }
}

export function rememberPaths(id: string | null, paths: string[]) {
    if (id?.startsWith('temporary-')) return;
    const key = 'draft-files:' + (id ?? 'new');
    try {
        if (paths.length) localStorage.setItem(key, JSON.stringify([...new Set(paths)]));
        else localStorage.removeItem(key);
    } catch { /* Storage may be unavailable. Keep the live attachments. */ }
}
