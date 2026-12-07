export function getCsrfHeaders(): Record<string, string> {
    if (typeof document === 'undefined') return {};
    const meta = document.querySelector<HTMLMetaElement>('meta[name="csrf-token"]')?.content;
    if (meta) return { 'X-CSRF-TOKEN': meta };
    const match = document.cookie.match(/(?:^|;\s*)XSRF-TOKEN=([^;]+)/);
    if (match?.[1]) return { 'X-XSRF-TOKEN': decodeURIComponent(match[1]) };
    return {};
}

export function getJsonHeaders(): Record<string, string> {
    return {
        ...getCsrfHeaders(),
        'Content-Type': 'application/json',
        Accept: 'application/json',
    };
}
