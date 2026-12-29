/** The system's own file and folder pickers. Each resolves to nothing chosen when the person cancels. */
export async function pickDocuments(): Promise<string[]> {
    const { open } = await import('@tauri-apps/plugin-dialog');
    // Spreadsheets are attached to one chat as tables, so the always-on list does not offer them.
    return (await open({ multiple: true, filters: [{ name: 'Documents', extensions: ['txt', 'md', 'json', 'pdf', 'docx'] }] })) ?? [];
}

export async function pickFolder(): Promise<string | null> {
    const { open } = await import('@tauri-apps/plugin-dialog');
    return open({ directory: true, multiple: false });
}
