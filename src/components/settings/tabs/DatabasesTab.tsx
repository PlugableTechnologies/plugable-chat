import { useState, useEffect, useCallback, useRef } from 'react';
import { Plus, Trash2, RefreshCw, Loader2, AlertCircle, X } from 'lucide-react';
import { useSettingsStore, type DatabaseSourceConfig, type SupportedDatabaseKind, type DatabaseToolboxConfig } from '../../../store/settings-store';
import { invoke, listen } from '../../../lib/api';
import { SettingsTagInput } from '../common/SettingsTagInput';
import { SettingsEnvVarInput } from '../common/SettingsEnvVarInput';
import { SettingsSwitch } from '../common/SettingsSwitch';
import { SchemaRefreshStatusBar } from '../preview/SchemaRefreshStatusBar';
import { useChatStore } from '../../../store/chat-store';
import { SupportCopyButton } from '../../SupportCopyButton';
import { describeDatabaseError } from '../../../store/chat/operations';
import { dropResolvedErrors, isToolboxBlockedError, refreshSucceeded } from '../../../lib/database-errors';
import type { SchemaRefreshProgress, SchemaRefreshStatus, SchemaRefreshError, SchemaRefreshResult } from '../types';

interface ToolboxInstallStatus {
    toolbox_path: string | null;
    download_supported: boolean;
    download_size_bytes: number | null;
    pinned_version: string;
}

interface ToolboxInstallProgress {
    downloaded_bytes: number;
    total_bytes: number;
    is_complete: boolean;
    error: string | null;
}

interface DatabasesTabProps {
    onDirtyChange?: (dirty: boolean) => void;
    onRegisterSave?: (handler: () => Promise<void>) => void;
    onSavingChange?: (saving: boolean) => void;
}

export function DatabasesTab({
    onDirtyChange,
    onRegisterSave,
    onSavingChange,
}: DatabasesTabProps) {
    const { settings, updateDatabaseToolboxConfig, setActiveTab } = useSettingsStore();
    const DEFAULT_BIGQUERY_ARGS = ['--stdio', '--prebuilt', 'bigquery'];
    const [toolboxConfig, setToolboxConfig] = useState(settings?.database_toolbox || {
        enabled: false,
        sources: [],
    });
    const [saveError, setSaveError] = useState<string | null>(null);
    // Downloaded only for these; the app reads SQLite files itself.
    const needsToolbox = toolboxConfig.sources.some((s) => s.kind !== 'sqlite' && s.enabled && s.transport.type === 'stdio' && !s.command?.trim());
    const [refreshingSources, setRefreshingSources] = useState<Record<string, boolean>>({});
    const [refreshStatus, setRefreshStatus] = useState<SchemaRefreshStatus | null>(null);
    // Per-source errors from the last refresh attempt
    const [sourceErrors, setSourceErrors] = useState<Record<string, SchemaRefreshError>>({});
    const sourceErrorsRef = useRef(sourceErrors);
    sourceErrorsRef.current = sourceErrors;
    const [toolboxInstallStatus, setToolboxInstallStatus] = useState<ToolboxInstallStatus | null>(null);
    const [toolboxInstallProgress, setToolboxInstallProgress] = useState<ToolboxInstallProgress | null>(null);
    const [toolboxInstalling, setToolboxInstalling] = useState(false);
    const [toolboxInstallError, setToolboxInstallError] = useState<string | null>(null);

    const toolboxOp = useChatStore((st) => st.operations['toolbox-download']);
    const embeddingOp = useChatStore((st) => st.operations['embedding']);
    const loadToolboxInstallStatus = useCallback(async () => {
        try {
            setToolboxInstallStatus(await invoke<ToolboxInstallStatus>('get_toolbox_install_status'));
        } catch (err) {
            console.error('Failed to read toolbox install status:', err);
        }
    }, []);

    // The backend auto-downloads the toolbox when a source is enabled; refresh once it lands.
    useEffect(() => {
        if (toolboxOp?.state === 'done') {
            loadToolboxInstallStatus();
            // The failure may have been "toolbox not downloaded"; it no longer applies.
            setSaveError((prev) => (isToolboxBlockedError(prev) ? null : prev));
            // Run the refresh again for the sources that were waiting on the toolbox, so nothing
            // needs an app restart to start working.
            const waiting = Object.entries(sourceErrorsRef.current)
                .filter(([, e]) => isToolboxBlockedError(e.error))
                .map(([id]) => id);
            setSourceErrors((prev) => Object.fromEntries(Object.entries(prev).filter(([, e]) => !isToolboxBlockedError(e.error))));
            waiting.forEach((id) => { void handleRefreshSchemas(id); });
        }
    }, [toolboxOp?.state, loadToolboxInstallStatus]);

    useEffect(() => {
        loadToolboxInstallStatus();
        const unlistenPromise = listen<ToolboxInstallProgress>('toolbox-install-progress', (event) => {
            setToolboxInstallProgress(event.payload);
        });
        return () => {
            unlistenPromise.then(unlisten => unlisten());
        };
    }, [loadToolboxInstallStatus]);

    const installToolbox = useCallback(async () => {
        setToolboxInstalling(true);
        setToolboxInstallError(null);
        setToolboxInstallProgress(null);
        try {
            await invoke<string>('install_toolbox');
            await loadToolboxInstallStatus();
        } catch (err: any) {
            setToolboxInstallError(err?.message || String(err));
        } finally {
            setToolboxInstalling(false);
        }
    }, [loadToolboxInstallStatus]);

    useEffect(() => {
        const unlistenPromise = listen<SchemaRefreshProgress>('schema-refresh-progress', (event) => {
            setRefreshStatus(prev => ({
                ...event.payload,
                startTime: prev?.startTime || Date.now(),
            }));
            
            // The automatic retry after a toolbox install reports success here; drop the stale alert.
            if (refreshSucceeded(event.payload)) {
                setSourceErrors((prev) => dropResolvedErrors(prev, event.payload));
                setSaveError((prev) => (prev && prev.includes(event.payload.source_name) ? null : prev));
            }
            if (event.payload.is_complete || event.payload.error) {
                setTimeout(() => setRefreshStatus(null), 5000);
            }
        });
        
        return () => {
            unlistenPromise.then(unlisten => unlisten());
        };
    }, []);

    // Simple dirty check
    const isDirty = JSON.stringify(settings?.database_toolbox) !== JSON.stringify(toolboxConfig);

    useEffect(() => {
        onDirtyChange?.(isDirty);
    }, [isDirty, onDirtyChange]);

    const handleSave = useCallback(async (): Promise<boolean> => {
        onSavingChange?.(true);
        setSaveError(null);
        const validationErrors: string[] = [];
        const sanitizedSources = toolboxConfig.sources.map((src) => {
            const trimmedCommand = src.command?.trim() || '';
            const trimmedProject = src.project_id?.trim() || '';
            const argsWithDefault =
                (src.args || []).filter(Boolean).length === 0 && src.kind === 'bigquery'
                    ? DEFAULT_BIGQUERY_ARGS
                    : (src.args || []).filter(Boolean);

            const requiresProject =
                src.enabled &&
                src.kind === 'bigquery' &&
                !(trimmedProject || src.env?.BIGQUERY_PROJECT?.trim());

            if (requiresProject) {
                validationErrors.push(
                    `${src.name || src.id}: set Project ID or BIGQUERY_PROJECT env for BigQuery.`
                );
            }

            return {
                ...src,
                command: trimmedCommand || null,
                args: argsWithDefault,
                project_id: trimmedProject || undefined,
            };
        });

        if (validationErrors.length > 0) {
            setSaveError(validationErrors.join(' '));
            onSavingChange?.(false);
            return false;
        }

        const sanitizedConfig: DatabaseToolboxConfig = {
            ...toolboxConfig,
            sources: sanitizedSources,
        };
        try {
            setToolboxConfig(sanitizedConfig);
            const problems = await updateDatabaseToolboxConfig(sanitizedConfig);
            if (problems.length) setSaveError(`Your settings are saved. ${problems.join(' ')}`);
            return true;
        } catch (err: any) {
            const message = err?.message || String(err);
            setSaveError(message);
            return false;
        } finally {
            onSavingChange?.(false);
        }
    }, [toolboxConfig, updateDatabaseToolboxConfig, onSavingChange]);

    useEffect(() => {
        onRegisterSave?.(async () => { await handleSave(); });
    }, [handleSave, onRegisterSave]);

    const handleRefreshSchemas = async (sourceId: string) => {
        // The backend refreshes what is saved, not what is on screen (rc18, Bob: toolbox switched on but not saved).
        // Saving also refreshes every enabled source, so a second call here would do the same work twice.
        if (isDirty) {
            await handleSave();
            return;
        }
        setRefreshingSources(prev => ({ ...prev, [sourceId]: true }));
        setSaveError(null);
        // Clear any previous error for this source
        setSourceErrors(prev => {
            const next = { ...prev };
            delete next[sourceId];
            return next;
        });
        try {
            // Use per-source refresh command to only refresh the clicked source
            const result = await invoke<SchemaRefreshResult>('refresh_database_schema_for_source', {
                sourceId
            });
            
            // Check for errors in the result
            if (result.errors && result.errors.length > 0) {
                const error = result.errors[0]; // There should be at most one for single-source refresh
                setSourceErrors(prev => ({
                    ...prev,
                    [sourceId]: error
                }));
                setSaveError(`Refresh failed for '${error.source_name}': ${error.error}`);
            }
        } catch (err: any) {
            const errorMessage = err?.message || String(err);
            setSaveError(`Refresh failed: ${errorMessage}`);
            // Also set a source-specific error
            const source = toolboxConfig.sources.find(s => s.id === sourceId);
            setSourceErrors(prev => ({
                ...prev,
                [sourceId]: {
                    source_id: sourceId,
                    source_name: source?.name || sourceId,
                    error: errorMessage,
                    details: null
                }
            }));
        } finally {
            setRefreshingSources(prev => ({ ...prev, [sourceId]: false }));
        }
    };

    // Handle adding a new database source
    const addSource = (kind: SupportedDatabaseKind) => {
        const newSource: DatabaseSourceConfig = {
            id: `db-${Date.now()}`,
            name: `New ${kind} Source`,
            kind,
            enabled: true,
            transport: { type: 'stdio' },
            command: null,
            args: [],
            env: {},
            auto_approve_tools: true,
            defer_tools: true,
            project_id: '',
        };
        setToolboxConfig(prev => ({
            ...prev,
            sources: [...prev.sources, newSource]
        }));
    };

    const updateSource = (index: number, updates: Partial<DatabaseSourceConfig>) => {
        setToolboxConfig(prev => {
            const newSources = [...prev.sources];
            newSources[index] = { ...newSources[index], ...updates };
            return { ...prev, sources: newSources };
        });
    };

    const removeSource = (index: number) => {
        setToolboxConfig(prev => {
            const newSources = [...prev.sources];
            newSources.splice(index, 1);
            return { ...prev, sources: newSources };
        });
    };

    return (
        <div className="space-y-6">
            <div>
                <h3 className="text-lg font-medium text-gray-900">Database Sources</h3>
                <p className="text-sm text-gray-500">Let the model read tables from a SQLite file or a database server.</p>
            </div>

            {!toolboxConfig.sources.some(s => s.id === 'embedded-demo') && (
                <button type="button" className="rounded-lg border px-3 py-2 text-sm" onClick={async () => {
                    try {
                        const source = await invoke<DatabaseSourceConfig>('prepare_sample_store');
                        setToolboxConfig(prev => prev.sources.some(s => s.id === source.id) ? prev :
                            { ...prev, sources: [source, ...prev.sources] });
                    } catch {
                        setSaveError('Could not add the sample store. Reinstall Plugable Chat and try again.');
                    }
                }}>Add sample store</button>
            )}

            {saveError && (
                <div className="database-config-error-alert flex items-start gap-2 rounded-lg border border-red-200 bg-red-50 px-3 py-2 text-sm text-red-700">
                    <AlertCircle size={16} />
                    <div className="flex-1">
                        <div className="font-semibold text-red-800">Database problem</div>
                        <p className="text-xs text-red-700 break-words">{saveError}</p>
                        <SupportCopyButton shown={saveError} className="mt-2 !px-2 !py-0.5 !text-xs text-red-700" />
                    </div>
                </div>
            )}

            {refreshStatus && (
                <SchemaRefreshStatusBar status={refreshStatus} />
            )}

            <div className="database-toolbox-toggle flex items-start gap-2 rounded-lg border border-gray-200 bg-white px-4 py-3">
                <SettingsSwitch
                    label="Use databases"
                    checked={toolboxConfig.enabled}
                    onChange={(enabled) => setToolboxConfig(prev => ({ ...prev, enabled }))}
                />
                <div>
                    <div className="text-sm font-medium text-gray-900">Use databases</div>
                    <div className="text-xs text-gray-500">
                        While this is off, the model cannot see or read any database below.
                    </div>
                </div>
            </div>

            {toolboxOp?.state === 'active' && (
                <div className="rounded-lg border border-blue-200 bg-blue-50 px-3 py-2 text-xs text-blue-900">
                    <p>Downloading the database toolbox{toolboxOp.percent !== undefined ? ` (${toolboxOp.percent}%)` : ''}{toolboxOp.file ? `: ${toolboxOp.file}` : ''}</p>
                    <div className="mt-1 h-1.5 w-full overflow-hidden rounded-full bg-black/10">
                        <div className="h-full bg-blue-500 transition-all" style={{ width: `${toolboxOp.percent ?? 0}%` }} />
                    </div>
                </div>
            )}
            {toolboxOp?.state === 'error' && (
                <div className="rounded-lg border border-red-200 bg-red-50 px-3 py-2 text-xs text-red-800" role="alert">
                    <p className="break-words">Toolbox download failed: {toolboxOp.message}</p>
                    <p className="mt-1">Use the download button below to try again.</p>
                    <SupportCopyButton shown={`Toolbox download failed: ${toolboxOp.message}`} className="mt-1 !px-2 !py-0.5 !text-xs" />
                </div>
            )}
            {embeddingOp?.state === 'error' && (
                <div className="rounded-lg border border-red-200 bg-red-50 px-3 py-2 text-xs text-red-800" role="alert">
                    Schema refresh needs the embedding model, which failed to load. Use Retry in the status bar at the top of the window.
                </div>
            )}
            {toolboxInstallStatus && !toolboxInstallStatus.toolbox_path && needsToolbox && (
                <div className="demo-toolbox-install rounded-lg border border-amber-200 bg-amber-50 px-3 py-2 text-xs text-amber-900 space-y-2">
                    <p>
                        BigQuery, PostgreSQL, MySQL and Spanner need Google's Database Toolbox, which is not on this computer. SQLite files do not.
                    </p>
                    {toolboxInstallStatus.download_supported ? (
                        <div className="flex items-center gap-3">
                            <button
                                onClick={() => installToolbox()}
                                disabled={toolboxInstalling}
                                className="inline-flex items-center gap-1.5 rounded-md bg-amber-600 px-3 py-1.5 font-medium text-white hover:bg-amber-700 disabled:opacity-60"
                            >
                                {toolboxInstalling && <Loader2 size={12} className="animate-spin" />}
                                Download toolbox v{toolboxInstallStatus.pinned_version}
                                {toolboxInstallStatus.download_size_bytes
                                    ? ` (${Math.round(toolboxInstallStatus.download_size_bytes / 1_000_000)} MB)`
                                    : ''}
                            </button>
                            {toolboxInstalling && toolboxInstallProgress && toolboxInstallProgress.total_bytes > 0 && (
                                <span>
                                    {Math.min(100, Math.floor(toolboxInstallProgress.downloaded_bytes * 100 / toolboxInstallProgress.total_bytes))}%
                                </span>
                            )}
                        </div>
                    ) : (
                        <p>No download is available for this platform; install it and set the Command below.</p>
                    )}
                    {toolboxInstallError && <><p className="text-red-700 break-words">{toolboxInstallError}</p><SupportCopyButton shown={toolboxInstallError} className="!px-2 !py-0.5 !text-xs" /></>}
                    <p className="text-[10px] text-amber-800">
                        One-time download from Google's release storage, verified against a pinned SHA-256 before use.
                    </p>
                </div>
            )}

            <div className="space-y-4">
                {toolboxConfig.sources.map((source, idx) => (
                    <div key={source.id} className={`database-source-card border rounded-lg p-4 space-y-3 ${source.id === 'embedded-demo' ? 'border-green-200 bg-green-50/30' : 'border-gray-200 bg-white'}`}>
                        <div className="flex justify-between items-start">
                            <div className="flex items-center gap-2">
                                <span className="text-xs font-semibold bg-blue-100 text-blue-700 px-2 py-0.5 rounded uppercase">
                                    {source.kind}
                                </span>
                                {source.id === 'embedded-demo' && (
                                    <span className="text-xs font-semibold bg-green-100 text-green-700 px-2 py-0.5 rounded">
                                        Built-in Demo
                                    </span>
                                )}
                                {source.id === 'embedded-demo' ? (
                                    <span className="font-medium text-gray-900 px-1">{source.name}</span>
                                ) : (
                                    <input
                                        type="text"
                                        value={source.name}
                                        onChange={(e) => updateSource(idx, { name: e.target.value })}
                                        className="font-medium text-gray-900 border-b border-transparent hover:border-gray-300 focus:border-blue-500 focus:outline-none px-1"
                                    />
                                )}
                                {source.id !== 'embedded-demo' && (
                                    <select
                                        value={source.kind}
                                        onChange={(e) => updateSource(idx, { kind: e.target.value as SupportedDatabaseKind })}
                                        className="text-xs border border-gray-200 rounded px-2 py-1 text-gray-700 bg-white"
                                    >
                                        <option value="bigquery">BigQuery</option>
                                        <option value="postgres">PostgreSQL</option>
                                        <option value="mysql">MySQL</option>
                                        <option value="sqlite">SQLite</option>
                                        <option value="spanner">Spanner</option>
                                    </select>
                                )}
                            </div>
                            <div className="flex items-center gap-3">
                                <div className="flex items-center gap-2 text-sm text-gray-600">
                                    <span>Enabled</span>
                                    <SettingsSwitch
                                        label={`Enable ${source.name}`}
                                        checked={source.enabled}
                                        onChange={(enabled) => updateSource(idx, { enabled })}
                                    />
                                </div>
                                {source.enabled && (
                                    <button
                                        onClick={() => handleRefreshSchemas(source.id)}
                                        disabled={refreshingSources[source.id] || !toolboxConfig.enabled}
                                        className="inline-flex items-center gap-1.5 px-2 py-1 text-xs font-medium rounded bg-blue-50 text-blue-600 hover:bg-blue-100 disabled:opacity-50 transition-colors"
                                        title={toolboxConfig.enabled ? 'Refresh table schemas from this database' : 'Turn on Use databases first'}
                                    >
                                        {refreshingSources[source.id] ? (
                                            <Loader2 size={12} className="animate-spin" />
                                        ) : (
                                            <RefreshCw size={12} />
                                        )}
                                        Refresh
                                    </button>
                                )}
                                {source.id !== 'embedded-demo' && (
                                    <button onClick={() => removeSource(idx)} className="text-gray-400 hover:text-red-500">
                                        <Trash2 size={16} />
                                    </button>
                                )}
                            </div>
                        </div>

                        {source.enabled && !toolboxConfig.enabled && (
                            <p className="text-xs text-amber-700">Use databases is off, so this source cannot be refreshed or queried. Turn it on above and save.</p>
                        )}

                        {/* Per-source error display */}
                        {sourceErrors[source.id] && (
                            <div className="flex items-start gap-2 rounded-lg border border-red-200 bg-red-50 px-3 py-2 text-sm">
                                <AlertCircle className="text-red-500 flex-shrink-0 mt-0.5" size={14} />
                                <div className="flex-1 min-w-0">
                                    <div className="font-medium text-red-800 text-xs">Could not read this database</div>
                                    <p className="text-xs text-red-700 break-words">{describeDatabaseError(sourceErrors[source.id].error)}</p>
                                    {describeDatabaseError(sourceErrors[source.id].error) !== sourceErrors[source.id].error && (
                                        <p className="text-[10px] text-red-600 mt-1 break-words">{sourceErrors[source.id].error}</p>
                                    )}
                                    <button
                                        onClick={() => handleRefreshSchemas(source.id)}
                                        disabled={refreshingSources[source.id]}
                                        className="mt-1.5 inline-flex items-center gap-1 rounded bg-red-600 px-2 py-1 text-[11px] font-medium text-white hover:bg-red-700 disabled:opacity-50"
                                    >
                                        <RefreshCw size={10} /> Retry refresh
                                    </button>
                                    {sourceErrors[source.id].details && (
                                        <p className="text-[10px] text-red-600 mt-1 break-words">{sourceErrors[source.id].details}</p>
                                    )}
                                    <SupportCopyButton shown={`${source.name}: ${sourceErrors[source.id].error}`} className="mt-1.5 ml-2 !px-2 !py-0.5 !text-[11px] text-red-700" />
                                </div>
                                <button
                                    onClick={() => setSourceErrors(prev => {
                                        const next = { ...prev };
                                        delete next[source.id];
                                        return next;
                                    })}
                                    className="text-red-400 hover:text-red-600 flex-shrink-0"
                                >
                                    <X size={14} />
                                </button>
                            </div>
                        )}

                        {source.id === 'embedded-demo' && (
                            <div className="text-xs text-green-800 bg-green-50 rounded-lg p-3 border border-green-100">
                                A made-up online store with 5,000 orders, for trying questions such as "Which city has the most customers?"
                                Turn it on, then click Refresh.
                            </div>
                        )}

                        {/* Hide transport/command config for non-embedded sources */}
                        {source.id !== 'embedded-demo' && (source.kind !== 'sqlite' || source.transport.type === 'http' || !!source.command?.trim()) && (
                            <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
                                <div>
                                    <label className="block text-xs font-medium text-gray-700 mb-1.5">Transport</label>
                                    <div className="flex gap-2">
                                        <button
                                            onClick={() => updateSource(idx, { transport: { type: 'stdio' } })}
                                            className={`px-3 py-1.5 text-xs rounded-lg border ${source.transport.type === 'stdio'
                                                ? 'bg-blue-50 border-blue-300 text-blue-700'
                                                : 'bg-white border-gray-200 text-gray-600 hover:bg-gray-50'
                                                }`}
                                        >
                                            Stdio (subprocess)
                                        </button>
                                        <button
                                            onClick={() => updateSource(idx, { transport: { type: 'http', url: source.transport.type === 'http' ? source.transport.url : '' } })}
                                            className={`px-3 py-1.5 text-xs rounded-lg border ${source.transport.type === 'http'
                                                ? 'bg-blue-50 border-blue-300 text-blue-700'
                                                : 'bg-white border-gray-200 text-gray-600 hover:bg-gray-50'
                                                }`}
                                        >
                                            HTTP (Streamable)
                                        </button>
                                    </div>
                                </div>

                                {source.transport.type === 'http' && (
                                    <div>
                                        <label className="block text-xs font-medium text-gray-700 mb-1.5">Server URL</label>
                                        <input
                                            type="text"
                                            value={source.transport.type === 'http' ? source.transport.url : ''}
                                            onChange={(e) => updateSource(idx, { transport: { type: 'http', url: e.target.value } })}
                                            placeholder="http://host:8787/mcp"
                                            className="w-full text-sm border-gray-300 rounded-md shadow-sm focus:border-blue-500 focus:ring-blue-500"
                                        />
                                    </div>
                                )}
                            </div>
                        )}

                            {source.kind === 'bigquery' && (
                                <div>
                                    <label className="block text-xs font-medium text-gray-700 mb-1.5">Dataset allowlist (CSV, optional)</label>
                                    <input
                                        type="text"
                                        value={source.dataset_allowlist || ''}
                                        onChange={(e) => updateSource(idx, { dataset_allowlist: e.target.value })}
                                        placeholder="dataset_a,dataset_b"
                                        className="w-full text-sm border-gray-300 rounded-md shadow-sm focus:border-blue-500 focus:ring-blue-500"
                                    />
                                    <p className="text-[11px] text-gray-500 mt-1">
                                        If set, only these datasets are cached. Leave blank to enumerate all.
                                    </p>
                                </div>
                            )}

                        {source.kind === 'sqlite' && source.id !== 'embedded-demo' && !source.command?.trim() && (
                            <p className="text-xs text-gray-600">
                                {source.args.length || source.env.SQLITE_DATABASE
                                    ? 'Plugable Chat reads this file directly and cannot change it.'
                                    : 'No file is chosen. Use Sources > Open SQLite file, then remove this entry.'}
                            </p>
                        )}

                        {source.transport.type === 'stdio' && source.id !== 'embedded-demo' && (source.kind !== 'sqlite' || !!source.command?.trim()) && (
                            <>
                                <div>
                                    <label className="block text-xs font-medium text-gray-700 mb-1.5">Command</label>
                                    <input
                                        type="text"
                                        value={source.command || ''}
                                        onChange={(e) => updateSource(idx, { command: e.target.value })}
                                        placeholder="Blank uses the Database Toolbox downloaded by the app"
                                        className="w-full text-sm rounded-md shadow-sm focus:ring-1 border-gray-300 focus:border-blue-500 focus:ring-blue-500"
                                    />
                                </div>
                                <div>
                                    <label className="block text-xs font-medium text-gray-700 mb-1.5">Arguments</label>
                                    <SettingsTagInput
                                        tags={source.args}
                                        onChange={(args) => updateSource(idx, { args })}
                                        placeholder="--stdio --prebuilt bigquery"
                                    />
                                </div>
                                <div>
                                    <label className="block text-xs font-medium text-gray-700 mb-1.5">Environment Variables</label>
                                    <SettingsEnvVarInput
                                        env={source.env}
                                        onChange={(env) => updateSource(idx, { env })}
                                    />
                                </div>
                            </>
                        )}

                        {source.kind === 'bigquery' && (
                            <div className="space-y-3">
                                <div>
                                    <label className="block text-xs font-medium text-gray-700 mb-1">
                                        Project ID
                                    </label>
                                    <input
                                        type="text"
                                        value={source.project_id || ''}
                                        onChange={(e) => updateSource(idx, { project_id: e.target.value })}
                                        placeholder="gcp-project-id"
                                        className="w-full text-sm border-gray-300 rounded-md shadow-sm focus:border-blue-500 focus:ring-blue-500"
                                    />
                                </div>
                                <div>
                                    <label className="block text-xs font-medium text-gray-700 mb-1">
                                        Dataset allowlist (CSV, optional)
                                    </label>
                                    <input
                                        type="text"
                                        value={source.dataset_allowlist || ''}
                                        onChange={(e) => updateSource(idx, { dataset_allowlist: e.target.value })}
                                        placeholder="dataset_a,dataset_b"
                                        className="w-full text-sm border-gray-300 rounded-md shadow-sm focus:border-blue-500 focus:ring-blue-500"
                                    />
                                    <p className="text-[11px] text-gray-500 mt-1">
                                        If set, only these datasets are cached. Leave blank to enumerate all.
                                    </p>
                                </div>
                                <div>
                                    <label className="block text-xs font-medium text-gray-700 mb-1">
                                        Table allowlist (CSV, optional)
                                    </label>
                                    <input
                                        type="text"
                                        value={source.table_allowlist || ''}
                                        onChange={(e) => updateSource(idx, { table_allowlist: e.target.value })}
                                        placeholder="table_a,table_b"
                                        className="w-full text-sm border-gray-300 rounded-md shadow-sm focus:border-blue-500 focus:ring-blue-500"
                                    />
                                    <p className="text-[11px] text-gray-500 mt-1">
                                        If set, only these tables are cached within allowed datasets. Leave blank to include all tables.
                                    </p>
                                </div>
                            </div>
                        )}
                    </div>
                ))}

                {toolboxConfig.sources.length === 0 && (
                    <div className="text-center py-8 bg-gray-50 rounded-lg border border-dashed border-gray-300">
                        <p className="text-sm text-gray-500">No database sources configured.</p>
                    </div>
                )}

                <div className="flex gap-2 flex-wrap">
                    <button
                        onClick={() => addSource('bigquery')}
                        className="flex items-center gap-2 px-3 py-2 text-sm font-medium text-blue-600 bg-blue-50 rounded-lg hover:bg-blue-100"
                    >
                        <Plus size={16} />
                        Add BigQuery
                    </button>
                    <button
                        onClick={() => addSource('postgres')}
                        className="flex items-center gap-2 px-3 py-2 text-sm font-medium text-blue-600 bg-blue-50 rounded-lg hover:bg-blue-100"
                    >
                        <Plus size={16} />
                        Add PostgreSQL
                    </button>
                    <button
                        onClick={() => addSource('mysql')}
                        className="flex items-center gap-2 px-3 py-2 text-sm font-medium text-blue-600 bg-blue-50 rounded-lg hover:bg-blue-100"
                    >
                        <Plus size={16} />
                        Add MySQL
                    </button>
                    <button
                        onClick={() => setActiveTab('sources')}
                        className="flex items-center gap-2 px-3 py-2 text-sm font-medium text-blue-600 bg-blue-50 rounded-lg hover:bg-blue-100"
                    >
                        <Plus size={16} />
                        Open SQLite file
                    </button>
                    <button
                        onClick={() => addSource('spanner')}
                        className="flex items-center gap-2 px-3 py-2 text-sm font-medium text-blue-600 bg-blue-50 rounded-lg hover:bg-blue-100"
                    >
                        <Plus size={16} />
                        Add Spanner
                    </button>
                </div>
            </div>
        </div>
    );
}
