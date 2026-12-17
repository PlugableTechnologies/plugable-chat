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
