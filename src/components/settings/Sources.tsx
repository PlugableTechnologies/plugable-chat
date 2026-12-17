import { useEffect, useState } from 'react';
import { invoke } from '../../lib/api';
import { parseSource } from '../../lib/source-import';
import { createNewServerConfig, useSettingsStore, type McpServerConfig, type McpTool } from '../../store/settings-store';

const button = 'rounded-lg border border-gray-300 px-3 py-2 text-sm hover:bg-blue-50 disabled:opacity-50';
const field = 'block w-full mt-1 p-2 border border-gray-300 rounded-lg';
const choices = ['Server URL', 'Local program', 'Import JSON'] as const;

export function Sources() {
    const { settings, setActiveTab, serverStatuses, addMcpServer, updateMcpServer } = useSettingsStore();
    const [sqlite, setSqlite] = useState<{name: string; tables: string[]; args: string[]; command: string}>();
    const [install, setInstall] = useState<string>();
    const [mode, choose] = useState<typeof choices[number]>('Server URL');
    const [name, rename] = useState('');
    const [address, changeAddress] = useState('');
    const [args, changeArgs] = useState('[]');
    const [review, preview] = useState<McpServerConfig>();
    const [tools, discover] = useState<McpTool[]>();
    const [error, fail] = useState('');
    const [busy, wait] = useState(false);
    const [saved, remember] = useState('');
    const servers = settings?.mcp_servers ?? [];
    const database = settings?.database_toolbox;
    const [tables, setTables] = useState<Record<string,number>>({});
    useEffect(() => {
        if (!database?.enabled) return;
        let active = true;
        invoke<Array<{source_id:string; tables: unknown[]}>>('get_cached_database_schemas')
            .then(result => {
                if (active && result) setTables(Object.fromEntries(result.map(s => [s.source_id, s.tables.length])));
            }).catch(() => { if (active) setTables({}); });
        return () => { active = false; };
    }, [database]);
    useEffect(() => {
        const state = useSettingsStore.getState();
        for (const server of settings?.mcp_servers ?? []) {
            if (server.enabled && !state.serverStatuses[server.id]?.tools)
                void state.refreshMcpTools(server.id).catch(() => {});
        }
    }, [settings?.mcp_servers]);

    async function browseDatabase(download = false) {
        wait(true);
        fail('');
        try {
            const status = await invoke<{toolbox_path?: string; download_supported: boolean; download_size_bytes?: number}>('get_toolbox_install_status');
            const command = status.toolbox_path || (download ? await invoke<string>('install_toolbox') : null);
            if (!command) {
                if (!status.download_supported) throw new Error('Install MCP Database Toolbox to open SQLite databases.');
                setInstall(status.download_size_bytes ? Math.ceil(status.download_size_bytes / 1048576) + ' MB' : 'size unavailable');
                return;
            }
            setInstall(undefined);
            const file = await invoke<{name: string; tables: string[]; args: string[]} | null>('choose_sqlite_source');
            if (file) setSqlite({ ...file, command });
        } catch (e) { fail(String(e)); }
        finally { wait(false); }
    }
    async function saveDatabase(file: NonNullable<typeof sqlite>) {
        wait(true);
        fail('');
        try {
            if (!database) throw new Error('Reopen Sources to load database settings.');
            if (database.sources.some(s => s.name.toLowerCase() === file.name.toLowerCase()))
                throw new Error('This name is already in use. Choose another connection name.');
            const config = { ...createNewServerConfig(), name: file.name, command: file.command,
                args: file.args, defer_tools: false, python_name: undefined };
            const available = await invoke<McpTool[]>('test_mcp_server_config', {config});
            if (!available.some(tool => tool.name === 'sqlite-sql')) throw new Error('Database component could not discover the SQLite tool.');
            await useSettingsStore.getState().updateDatabaseToolboxConfig({
                enabled: true, sources: [...database.sources, { ...config, kind: 'sqlite', enabled: true }]
            });
            setSqlite(undefined);
            setActiveTab('databases');
        } catch (e) { fail(String(e)); }
        finally { wait(false); }
    }
    function reset() {
        preview(undefined);
        discover(undefined);
        fail('');
    }
    function validate() {
        try {
            let raw = address;
            if (mode !== 'Import JSON') {
                let values;
                try { values = mode === 'Local program' ? JSON.parse(args) : []; }
                catch { throw new Error('Enter arguments as a JSON array of strings.'); }
                raw = JSON.stringify({ mcpServers: { [name]: mode === 'Local program'
                    ? { command: address, args: values } : { url: address } } });
            }
            const source = parseSource(raw, servers.map(s => s.name));
            preview({ ...createNewServerConfig(), ...source, python_name: undefined });
            fail('');
        } catch (e) { fail((e as Error).message); }
    }
    async function connect(config: McpServerConfig) {
        wait(true);
        fail('');
        try {
            if (!tools) {
                const found = await invoke<McpTool[]>('test_mcp_server_config', { config });
                if (!found.length) throw new Error('No tools found. Check the server configuration and test again.');
                discover(found);
                return;
            }
            if (!servers.some(s => s.id === config.id)) {
                await addMcpServer(config);
                const state = useSettingsStore.getState();
                if (!state.settings?.mcp_servers.some(s => s.id === config.id))
                    throw new Error(state.error || 'Could not save the connection.');
            }
            await updateMcpServer({ ...config, enabled: true });
            remember(config.name);
            reset();
            rename('');
            changeAddress('');
            changeArgs('[]');
        } catch (e) {
            fail(String(e) + ' Check the address or program, then retry.');
            discover(undefined);
        } finally { wait(false); }
    }
    return <section className="settings-sources space-y-5 text-sm">
        <h2 className="text-lg font-semibold">Sources</h2>
        {error && <p role="alert" className="sticky top-0 bg-red-50 p-3 text-red-700 break-words">{error}</p>}
        <div className="grid gap-3 sm:grid-cols-2">
            <button className={button} onClick={() => setActiveTab('files')}>Manage files and folders</button>
            <button className={button} onClick={() => setActiveTab('databases')}>Connect a database</button>
        </div>
        <button className={button} disabled={busy} onClick={() => browseDatabase(!!install)}>
            {install ? 'Install database component (' + install + ')' : 'Open SQLite file'}
        </button>
        {sqlite && <div className="border p-3 space-y-2 rounded-lg">
            <label>Database name<input className={field} value={sqlite.name} onChange={e => setSqlite({...sqlite, name:e.target.value})} /></label>
            <p>Read-only · All {sqlite.tables.length} tables in this local file will be available to the model.</p>
            <p className="max-h-28 overflow-auto break-words">{sqlite.tables.join(', ')}</p>
            {!database?.enabled && <p>Connecting enables Database Toolbox and any previously enabled sources.</p>}
            <button className={button} disabled={busy || !sqlite.name.trim()} onClick={() => saveDatabase(sqlite)}>Test and connect database</button>
            <button className={button} disabled={busy} onClick={() => setSqlite(undefined)}>Cancel</button>
        </div>}
        <p>Use + in chat to attach files, folders, tables or tools. External services may receive data from your questions.</p>
        {settings?.always_on_rag_paths?.map(path => <button key={path} className={button} onClick={() => setActiveTab('files')}>
            {path.split(/[\\/]/).pop()} · All chats · Manage
        </button>)}
        {database?.sources.filter(s => s.id !== 'embedded-demo' || s.enabled).map(s =>
            <button key={s.id} className={button} onClick={() => setActiveTab('databases')}>
                {s.name} · {s.kind} · {database.enabled && s.enabled ? tables[s.id] === 0 ? 'No tables · Refresh' :
                    tables[s.id] ? tables[s.id] + ' cached tables' : 'Enabled' : 'Off'} · Manage
            </button>)}
        <div className="flex items-center justify-between">
            <h3 className="font-semibold">Apps and tools (MCP)</h3>
            <button className={button} onClick={() => setActiveTab('tools')}>Manage tools</button>
        </div>
        {servers.map(s => {
            const status = serverStatuses[s.id];
            return <div key={s.id} className="source-server border rounded-lg p-3 space-y-2">
                <div className="flex gap-2 flex-wrap items-center">
                    <strong className="break-all">{s.name}</strong>
                    <span>{!s.enabled ? 'Off' : status?.refreshing ? 'Checking…' : status?.error ? 'Needs attention' :
                        status?.connected ? 'Connected' : 'Checking'}</span>
                    {s.enabled && status?.lastRefresh && <span className="text-xs">Last discovery {new Date(status.lastRefresh).toLocaleTimeString()}</span>}
                    {s.enabled && <button className={button} disabled={status?.refreshing}
                        onClick={() => useSettingsStore.getState().testConnection(s.id)}>Reconnect</button>}
                    <button className={button} onClick={() => setActiveTab('tools')}>Manage</button>
                </div>
                {s.enabled && status?.error && <p className="text-red-700">Check the server, then reconnect. No previous calls will be sent again.</p>}
                {s.enabled && !!status?.tools?.length && <details>
                    <summary>{status.tools.length} {status.tools.length === 1 ? 'tool' : 'tools'}</summary>
                    {status.tools.map(t => <p key={t.name}><strong>{t.name}</strong> {t.description}</p>)}
                </details>}
            </div>;
        })}
        {saved && <p role="status">{saved} connected. Attach a tool with + in chat and ask what it can do.</p>}
        <fieldset disabled={busy || !!review} className="space-y-3">
            <legend className="font-medium">Add a connection</legend>
            <div className="flex flex-wrap gap-2">{choices.map(c =>
                <button key={c} aria-pressed={mode === c} className={button + ' aria-pressed:bg-blue-100'} onClick={() => {
                    choose(c); changeAddress(''); reset();
                }}>{c}</button>)}</div>
            {mode !== 'Import JSON' && <label className="block">Connection name<input className={field} value={name} onChange={e => rename(e.target.value)} /></label>}
            {mode === 'Import JSON'
                ? <label className="block">MCP configuration<textarea className={field} rows={4} value={address} onChange={e => changeAddress(e.target.value)} /></label>
                : <label className="block">{mode === 'Server URL' ? 'MCP server URL' : 'Program path'}<input className={field} value={address} onChange={e => changeAddress(e.target.value)} /></label>}
            {mode === 'Local program' && <label className="block">Arguments (JSON array)<input className={field} value={args} onChange={e => changeArgs(e.target.value)} /></label>}
            {!review && <button className={button} onClick={validate}>Review connection</button>}
        </fieldset>
        {review && <div className="space-y-3 break-all">
            <strong>{review.name}</strong>
            <p>{review.transport.type === 'http' ? 'Testing contacts ' + review.transport.url :
                'Testing runs this program on your computer. Continue only if you trust it. ' + JSON.stringify([review.command, ...review.args])}</p>
            {tools?.map(t => <p key={t.name}><strong>{t.name}</strong> {t.description}</p>)}
            <p>Tools require approval. Do not include secrets in arguments.</p>
            <button disabled={busy} className={button} onClick={reset}>Edit</button>
            <button disabled={busy} className={button} onClick={() => connect(review)}>
                {busy ? 'Working…' : tools ? 'Save and connect' : 'Test connection'}
            </button>
        </div>}

        <button className={button} onClick={() => setActiveTab('databases')}>Try sample data · Chicago</button>
    </section>;
}
