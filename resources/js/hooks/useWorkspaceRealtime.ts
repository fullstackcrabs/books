import { router, usePage } from '@inertiajs/react';
import { useCallback, useEffect, useRef, useState } from 'react';
import type { SharedProps, WorkspaceRealtimeEvent } from '@/types/books';

export const ALL_WORKSPACE_EVENTS: WorkspaceRealtimeEvent[] = [
    'journal.posted',
    'journal.voided',
    'journal.amended',
    'reconciliation.updated',
    'reconciliation.finalized',
    'period.closed',
    'period.reopened',
    'account.updated',
    'category_mapping.updated',
    'member.updated',
];

interface EchoChannel {
    listen: (event: string, cb: (payload: unknown) => void) => EchoChannel;
    stopListening: (event: string) => void;
}

interface EchoInstance {
    private: (channel: string) => EchoChannel;
    leave: (channel: string) => void;
}

declare global {
    interface Window {
        Echo?: EchoInstance;
    }
}

interface UseWorkspaceRealtimeOptions {
    events?: WorkspaceRealtimeEvent[];
    /** When true (unsaved form edits), never auto-reload; surface a refresh banner instead. */
    isDirty?: boolean;
    /** Optional subset of Inertia props to reload on read-only views. */
    reloadProps?: string[];
    /** Debounce window (ms) to coalesce rapid post-commit bursts. */
    debounceMs?: number;
}

export function useWorkspaceRealtime(options: UseWorkspaceRealtimeOptions = {}) {
    const { events = ALL_WORKSPACE_EVENTS, isDirty = false, reloadProps, debounceMs = 450 } = options;
    const { workspace, realtime } = usePage<SharedProps>().props;

    const [hasPendingUpdate, setHasPendingUpdate] = useState(false);
    const [lastEvent, setLastEvent] = useState<WorkspaceRealtimeEvent | null>(null);
    const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
    const isDirtyRef = useRef(isDirty);
    isDirtyRef.current = isDirty;

    const reloadPropsKey = reloadProps ? reloadProps.join(',') : '';
    const eventsKey = events.join(',');

    const triggerReload = useCallback(() => {
        setHasPendingUpdate(false);
        const only = reloadPropsKey ? reloadPropsKey.split(',').filter(Boolean) : undefined;
        router.reload({
            ...(only && only.length > 0 ? { only } : {}),
            preserveUrl: true,
        });
    }, [reloadPropsKey]);

    const dismissUpdate = useCallback(() => {
        setHasPendingUpdate(false);
    }, []);

    useEffect(() => {
        if (typeof window === 'undefined' || !workspace?.id) return;

        const channelName = realtime?.channel ?? `private-workspaces.${workspace.id}`;
        const watchedEvents = new Set<string>(eventsKey.split(',').filter(Boolean));

        const handleIncoming = (eventName: string) => {
            if (!watchedEvents.has(eventName)) return;
            setLastEvent(eventName as WorkspaceRealtimeEvent);

            if (isDirtyRef.current) {
                setHasPendingUpdate(true);
                return;
            }

            if (timerRef.current) clearTimeout(timerRef.current);
            timerRef.current = setTimeout(() => {
                triggerReload();
            }, debounceMs);
        };

        // 1. Laravel Reverb / Echo private channel if configured on window.Echo
        const echo = window.Echo;
        let boundChannel: EchoChannel | null = null;
        if (echo) {
            const echoChannelName = channelName.replace(/^private-/, '');
            boundChannel = echo.private(echoChannelName);
            for (const ev of watchedEvents) {
                boundChannel.listen(`.${ev}`, () => handleIncoming(ev));
            }
        }

        // 2. Local browser CustomEvent bridge (`books:workspace-event`) for SSE/testing
        const onCustomEvent = (e: Event) => {
            const detail = (e as CustomEvent<{ workspaceId?: string; event?: string }>).detail;
            if (!detail?.event) return;
            if (detail.workspaceId && detail.workspaceId !== workspace.id) return;
            handleIncoming(detail.event);
        };
        window.addEventListener('books:workspace-event', onCustomEvent);

        return () => {
            window.removeEventListener('books:workspace-event', onCustomEvent);
            if (timerRef.current) {
                clearTimeout(timerRef.current);
                timerRef.current = null;
            }
            if (boundChannel && echo) {
                for (const ev of watchedEvents) {
                    boundChannel.stopListening(`.${ev}`);
                }
                echo.leave(channelName.replace(/^private-/, ''));
            }
        };
    }, [workspace?.id, realtime?.channel, eventsKey, debounceMs, triggerReload]);

    return {
        hasPendingUpdate,
        lastEvent,
        refreshNow: triggerReload,
        dismissUpdate,
    };
}
