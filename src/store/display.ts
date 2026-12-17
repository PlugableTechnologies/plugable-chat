import { create } from 'zustand';

type Theme = 'light' | 'dark' | 'system';
type Overrides = { developer_mode?: boolean | null; theme?: Theme | null };

function read(key: string) {
    try { return localStorage.getItem(key); } catch { return null; }
}
const saved = read('chat.theme');
const theme: Theme = saved === 'dark' || saved === 'light' ? saved : 'system';

export const useDisplay = create<{
    developer: boolean;
    theme: Theme;
    launch: Overrides;
    applyLaunch: (values: Overrides) => void;
    change: (values: Overrides) => void;
}>((set, get) => ({
    developer: read('chat.developer') === 'true',
    theme,
    launch: {},
    applyLaunch: ({ developer_mode, theme }) => set(state => ({
        launch: { developer_mode, theme },
        developer: developer_mode ?? state.developer,
        theme: theme ?? state.theme,
    })),
    change: values => {
        const { launch } = get();
        if (values.developer_mode != null && launch.developer_mode == null) {
            localStorage.setItem('chat.developer', String(values.developer_mode));
            set({ developer: values.developer_mode });
        }
        if (values.theme && !launch.theme) {
            localStorage.setItem('chat.theme', values.theme);
            set({ theme: values.theme });
        }
    },
}));
