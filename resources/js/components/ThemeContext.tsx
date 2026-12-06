import { createContext, useCallback, useContext, useEffect, useState } from 'react';
import type { ReactNode } from 'react';

export type ThemeMode = 'light' | 'dark' | 'system';

interface ThemeContextValue {
    mode: ThemeMode;
    resolved: 'light' | 'dark';
    cycle: () => void;
    setMode: (m: ThemeMode) => void;
}

const STORAGE_KEY = 'books-theme';

function getSystemPreference(): 'light' | 'dark' {
    if (typeof window === 'undefined') return 'light';
    return window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light';
}

function resolveTheme(mode: ThemeMode): 'light' | 'dark' {
    if (mode === 'system') return getSystemPreference();
    return mode;
}

const ThemeContext = createContext<ThemeContextValue>({
    mode: 'light',
    resolved: 'light',
    cycle: () => {},
    setMode: () => {},
});

export function ThemeProvider({ children }: { children: ReactNode }) {
    // 'system' matches the app.html default; the stored choice loads after hydration so SSR markup matches.
    const [mode, setModeState] = useState<ThemeMode>('system');

    useEffect(() => {
        try {
            const stored = window.localStorage.getItem(STORAGE_KEY);
            if (stored === 'light' || stored === 'dark' || stored === 'system') {
                setModeState(stored);
            }
        } catch {
            // Storage may be blocked in private/sandboxed contexts.
        }
    }, []);

    const resolved = resolveTheme(mode);

    useEffect(() => {
        const root = document.documentElement;
        if (resolved === 'dark') {
            root.classList.add('dark');
        } else {
            root.classList.remove('dark');
        }
        root.setAttribute('data-theme', resolved);
    }, [resolved]);

    useEffect(() => {
        if (mode !== 'system') return;
        const mql = window.matchMedia('(prefers-color-scheme: dark)');
        const handler = () => {
            const root = document.documentElement;
            const next = getSystemPreference();
            if (next === 'dark') root.classList.add('dark');
            else root.classList.remove('dark');
            root.setAttribute('data-theme', next);
        };
        mql.addEventListener('change', handler);
        return () => mql.removeEventListener('change', handler);
    }, [mode]);

    const setMode = useCallback((m: ThemeMode) => {
        setModeState(m);
        try {
            window.localStorage.setItem(STORAGE_KEY, m);
        } catch {
            // Storage may be blocked in private/sandboxed contexts.
        }
    }, []);

    const cycle = useCallback(() => {
        setMode(mode === 'light' ? 'dark' : mode === 'dark' ? 'system' : 'light');
    }, [mode, setMode]);

    return <ThemeContext.Provider value={{ mode, resolved, cycle, setMode }}>{children}</ThemeContext.Provider>;
}

export function useTheme(): ThemeContextValue {
    return useContext(ThemeContext);
}
