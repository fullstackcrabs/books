import { useCallback, useSyncExternalStore } from 'react';

export const BREAKPOINTS = {
    sm: 640,
    md: 768,
    lg: 1024,
    xl: 1280,
    '2xl': 1536,
} as const;

export type BreakpointToken = keyof typeof BREAKPOINTS;

const EMPTY_SUBSCRIBE = () => () => {};

export function useMediaQueryLive(query: string, serverValue = false): boolean {
    const subscribe = useCallback(
        (onChange: () => void) => {
            if (typeof window === 'undefined' || !window.matchMedia) return () => {};
            const mql = window.matchMedia(query);
            mql.addEventListener('change', onChange);
            return () => mql.removeEventListener('change', onChange);
        },
        [query],
    );

    const getSnapshot = useCallback(() => {
        if (typeof window === 'undefined' || !window.matchMedia) return serverValue;
        return window.matchMedia(query).matches;
    }, [query, serverValue]);

    const getServerSnapshot = useCallback(() => serverValue, [serverValue]);

    return useSyncExternalStore(
        typeof window === 'undefined' ? EMPTY_SUBSCRIBE : subscribe,
        getSnapshot,
        getServerSnapshot,
    );
}

export function useMinWidth(token: BreakpointToken): boolean {
    return useMediaQueryLive(`(min-width: ${BREAKPOINTS[token]}px)`, false);
}

export function useIsMobile(): boolean {
    return !useMinWidth('md');
}

export function useIsCompactNav(): boolean {
    return !useMinWidth('lg');
}

export function usePrefersReducedMotion(): boolean {
    return useMediaQueryLive('(prefers-reduced-motion: reduce)', false);
}

export function useIsTouch(): boolean {
    return useMediaQueryLive('(pointer: coarse)', false);
}
