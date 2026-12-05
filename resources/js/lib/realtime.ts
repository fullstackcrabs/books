import Echo from 'laravel-echo';
import Pusher from 'pusher-js';
import { getCsrfHeaders } from '@/lib/csrf';

declare global {
    interface Window {
        Pusher?: typeof Pusher;
    }
}

/**
 * Lazily initializes Laravel Echo against Laravel Reverb when `VITE_REVERB_APP_KEY`
 * is present. SSR-safe and idempotent; no-ops cleanly in local/test builds without Reverb.
 */
export function initWorkspaceEcho(): void {
    if (typeof window === 'undefined') return;
    if (window.Echo) return;

    const env = import.meta.env as Record<string, string | undefined>;
    const key = env.VITE_REVERB_APP_KEY;
    if (!key) return;

    const scheme = env.VITE_REVERB_SCHEME ?? (window.location.protocol === 'https:' ? 'https' : 'http');
    const host = env.VITE_REVERB_HOST ?? window.location.hostname;
    const port = Number(env.VITE_REVERB_PORT ?? (scheme === 'https' ? 443 : 8080));

    window.Pusher = Pusher;
    const echoInstance = new Echo({
        broadcaster: 'reverb',
        key,
        wsHost: host,
        wsPort: port,
        wssPort: port,
        forceTLS: scheme === 'https',
        enabledTransports: ['ws', 'wss'],
        authEndpoint: '/broadcasting/auth',
        auth: {
            headers: {
                ...getCsrfHeaders(),
            },
        },
    });
    window.Echo = echoInstance as unknown as Window['Echo'];
}
