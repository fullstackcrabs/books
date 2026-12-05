import { RefreshCw, X } from 'lucide-react';
import type { WorkspaceRealtimeEvent } from '@/types/books';

interface RealtimeBannerProps {
    visible: boolean;
    lastEvent?: WorkspaceRealtimeEvent | null;
    onRefresh: () => void;
    onDismiss: () => void;
}

const EVENT_LABELS: Partial<Record<WorkspaceRealtimeEvent, string>> = {
    'journal.posted': 'A journal entry was posted',
    'journal.voided': 'A journal entry was voided',
    'journal.amended': 'A journal entry was amended',
    'reconciliation.updated': 'Reconciliation was updated',
    'reconciliation.finalized': 'Reconciliation was finalized',
    'period.closed': 'Accounting period lock was updated',
    'period.reopened': 'Accounting period was reopened',
    'account.updated': 'Chart of accounts changed',
    'category_mapping.updated': 'Category mappings changed',
    'member.updated': 'Workspace team changed',
};

export function RealtimeBanner({ visible, lastEvent, onRefresh, onDismiss }: RealtimeBannerProps) {
    if (!visible) return null;

    const label = (lastEvent && EVENT_LABELS[lastEvent]) || 'Workspace data changed in another session';

    return (
        <div
            role="status"
            aria-live="polite"
            className="mb-4 flex items-center justify-between gap-3 rounded-xl border border-teal-200 bg-teal-50/90 px-4 py-2.5 text-xs text-teal-900 shadow-xs dark:border-teal-800/60 dark:bg-teal-950/50 dark:text-teal-200"
        >
            <div className="flex items-center gap-2 font-medium">
                <span className="h-2 w-2 rounded-full bg-emerald-500" />
                <span>{label}. Refresh when you are ready so your unsaved edits stay safe.</span>
            </div>
            <div className="flex shrink-0 items-center gap-1.5">
                <button
                    type="button"
                    onClick={onRefresh}
                    className="inline-flex cursor-pointer items-center gap-1 rounded-lg bg-[var(--color-app-header-teal)] px-2.5 py-1 text-xs font-semibold text-white hover:bg-[#248f82]"
                >
                    <RefreshCw className="h-3 w-3" />
                    Refresh
                </button>
                <button
                    type="button"
                    onClick={onDismiss}
                    aria-label="Dismiss update notice"
                    className="cursor-pointer rounded-lg p-1 text-teal-700 hover:bg-teal-100 dark:text-teal-300 dark:hover:bg-teal-900/50"
                >
                    <X className="h-3.5 w-3.5" />
                </button>
            </div>
        </div>
    );
}
