import { formatVersionReport, type VersionInfo } from './version-info.ts';

export interface SupportDeps {
    invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
    writeClipboard: (text: string) => Promise<void>;
}

export async function copySupportDetails(_shown: string, deps: SupportDeps): Promise<{ ok: boolean; text: string }> {
    let text: string;
    try {
        text = await deps.invoke<string>('get_support_bundle', { extra: null });
    } catch {
        let version = 'Plugable Chat version: unavailable';
        try {
            version = formatVersionReport(await deps.invoke<VersionInfo>('get_version_info'));
        } catch {
            // the version is best effort here: the point is to still copy something
        }
        text = version;
    }
    try {
        await deps.writeClipboard(text);
        return { ok: true, text };
    } catch {
        return { ok: false, text };
    }
}
