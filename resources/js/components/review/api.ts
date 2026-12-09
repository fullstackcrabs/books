import { getJsonHeaders } from '@/lib/csrf';
import { workspacePath } from '@/types/books';

export class ApiRequestError extends Error {
    status: number;

    constructor(status: number, message: string) {
        super(message);
        this.status = status;
    }
}

export async function fetchWorkspaceJson<T>(slug: string, path: string): Promise<T> {
    const response = await fetch(workspacePath(slug, path), {
        credentials: 'same-origin',
        headers: { Accept: 'application/json' },
    });
    if (!response.ok) {
        let message = response.statusText || `Request failed with HTTP ${response.status}`;
        const body = (await response.json().catch(() => null)) as { message?: unknown } | null;
        if (typeof body?.message === 'string' && body.message.trim()) message = body.message;
        if (response.status === 403) {
            message = 'You do not have permission to view this workspace data in the current role.';
        }
        throw new ApiRequestError(response.status, message);
    }
    return (await response.json()) as T;
}

export async function postWorkspaceJson<T>(
    slug: string,
    path: string,
    body: unknown,
    forbiddenMessage = 'Your current workspace role cannot approve proposal effects.',
): Promise<T> {
    const response = await fetch(workspacePath(slug, path), {
        method: 'POST',
        credentials: 'same-origin',
        headers: getJsonHeaders(),
        body: JSON.stringify(body),
    });
    if (!response.ok) {
        let message = response.statusText || `Request failed with HTTP ${response.status}`;
        const body = (await response.json().catch(() => null)) as { message?: unknown } | null;
        if (typeof body?.message === 'string' && body.message.trim()) message = body.message;
        if (response.status === 403) {
            message = forbiddenMessage;
        }
        throw new ApiRequestError(response.status, message);
    }
    return (await response.json()) as T;
}
