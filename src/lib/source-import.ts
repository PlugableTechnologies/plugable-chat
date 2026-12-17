export function parseSource(text: string, existing: string[]) {
    let data;
    try { data = JSON.parse(text); }
    catch { throw new Error('Check the JSON syntax and try again.'); }
    const entries = Object.entries(data?.mcpServers ?? {});
    if (entries.length !== 1) throw new Error('Include exactly one named server under mcpServers.');
    const [raw, value] = entries[0];
    const name = raw.trim();
    if (!name || existing.some(n => n.trim().toLowerCase() === name.toLowerCase()))
        throw new Error('Choose a unique name for this connection.');
    if (!value || typeof value !== 'object' || Array.isArray(value)) throw new Error('Expected a server configuration.');
    const config = value as Record<string, unknown>;
    for (const key of Object.keys(config)) {
        if (!['command', 'args', 'url', 'type'].includes(key))
            throw new Error('Unsupported field “' + key + '”. Import only public connection details without secrets.');
    }
    if ('url' in config) {
        if ('command' in config || 'args' in config || (config.type !== undefined && config.type !== 'http'))
            throw new Error('Use only a URL for a remote HTTP server.');
        const url = typeof config.url === 'string' ? config.url.trim() : '';
        let endpoint;
        try { endpoint = new URL(url); }
        catch { throw new Error('Enter a complete server URL.'); }
        if (endpoint.protocol !== 'https:' && !(endpoint.protocol === 'http:' &&
            ['localhost', '127.0.0.1', '[::1]'].includes(endpoint.hostname)))
            throw new Error('Use HTTPS for remote servers.');
        if (endpoint.username || endpoint.password || endpoint.search || endpoint.hash)
            throw new Error('Remove credentials, query parameters and fragments from the URL.');
        return { name, transport: { type: 'http' as const, url }, command: null, args: [] as string[] };
    }
    if (config.type !== undefined && config.type !== 'stdio') throw new Error('Expected a local stdio server.');
    const command = typeof config.command === 'string' ? config.command.trim() : '';
    if (!command || /[\r\n\0]/.test(command)) throw new Error('Enter the program name or path.');
    const args = config.args === undefined ? [] : config.args;
    if (!Array.isArray(args) || !args.every(a => typeof a === 'string' && !a.includes('\0')))
        throw new Error('Arguments must be a JSON array of strings.');
    return { name, command, args: args as string[], transport: { type: 'stdio' as const } };
}
