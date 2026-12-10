import type { ReactNode } from 'react';

export function stateLabel(value: string | null | undefined): string {
    if (!value) return 'Unavailable';
    return value.replaceAll('_', ' ');
}

export function shortHash(value: string | null | undefined, prefix = 10): string {
    if (!value) return 'Unavailable';
    return value.length <= prefix ? value : `${value.slice(0, prefix)}…`;
}

export function formatBytes(bytes: number | null | undefined): string {
    if (bytes === null || bytes === undefined) return 'Unavailable';
    if (bytes < 1024) return `${bytes} B`;
    if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
    return `${(bytes / (1024 * 1024)).toFixed(2)} MiB`;
}

export function formatDateTime(value: string | null | undefined): string {
    if (!value) return 'Unavailable';
    const date = new Date(value);
    if (Number.isNaN(date.getTime())) return value;
    return new Intl.DateTimeFormat(undefined, {
        month: 'short',
        day: 'numeric',
        year: 'numeric',
        hour: 'numeric',
        minute: '2-digit',
    }).format(date);
}

export function StateBadge({
    axis,
    value,
}: {
    axis: 'ingestion' | 'review' | 'commit';
    value: string | null | undefined;
}) {
    const state = value ?? 'unavailable';
    let classes =
        'border-slate-200 bg-slate-50 text-slate-700 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300';
    if (axis === 'commit') {
        if (state === 'ready_to_commit') {
            classes =
                'border-teal-200 bg-teal-50 text-teal-800 dark:border-teal-900/70 dark:bg-teal-950/40 dark:text-teal-200';
        } else if (state === 'commit_in_progress') {
            classes =
                'border-amber-200 bg-amber-50 text-amber-800 dark:border-amber-900/70 dark:bg-amber-950/40 dark:text-amber-200';
        } else if (state === 'journal_draft_committed') {
            classes =
                'border-sky-200 bg-sky-50 text-sky-800 dark:border-sky-900/70 dark:bg-sky-950/40 dark:text-sky-200';
        } else if (state === 'journal_post_committed') {
            classes =
                'border-emerald-200 bg-emerald-50 text-emerald-800 dark:border-emerald-900/70 dark:bg-emerald-950/40 dark:text-emerald-200';
        } else if (state === 'statement_line_committed') {
            classes =
                'border-violet-200 bg-violet-50 text-violet-800 dark:border-violet-900/70 dark:bg-violet-950/40 dark:text-violet-200';
        } else if (state === 'commit_failed') {
            classes =
                'border-rose-200 bg-rose-50 text-rose-800 dark:border-rose-900/70 dark:bg-rose-950/40 dark:text-rose-200';
        }
    } else if (state.includes('quarantined') || state.includes('failed') || state.includes('rejected')) {
        classes =
            'border-rose-200 bg-rose-50 text-rose-800 dark:border-rose-900/70 dark:bg-rose-950/40 dark:text-rose-200';
    } else if (
        state.includes('needs') ||
        state.includes('not_ready') ||
        state.includes('normalizing') ||
        state.includes('progress')
    ) {
        classes =
            'border-amber-200 bg-amber-50 text-amber-800 dark:border-amber-900/70 dark:bg-amber-950/40 dark:text-amber-200';
    } else if (
        state.includes('normalized') ||
        state.includes('ready') ||
        state.includes('committed') ||
        state.includes('applied')
    ) {
        classes =
            'border-emerald-200 bg-emerald-50 text-emerald-800 dark:border-emerald-900/70 dark:bg-emerald-950/40 dark:text-emerald-200';
    }

    return (
        <span
            className={`inline-flex max-w-full items-center gap-1 rounded-md border px-1.5 py-0.5 text-[10px] font-semibold whitespace-nowrap ${classes}`}
            title={`${axis}: ${stateLabel(value)}`}
        >
            <span className="text-[9px] font-medium opacity-75 uppercase">{axis}</span>
            <span className="truncate">{stateLabel(value)}</span>
        </span>
    );
}

export function Field({ label, children, mono = false }: { label: string; children: ReactNode; mono?: boolean }) {
    return (
        <div className="min-w-0">
            <dt className="text-[10px] font-semibold tracking-wide text-slate-500 uppercase dark:text-slate-400">
                {label}
            </dt>
            <dd
                className={`mt-0.5 wrap-anywhere text-sm text-slate-900 dark:text-slate-100 ${
                    mono ? 'font-mono text-[12px]' : ''
                }`}
            >
                {children}
            </dd>
        </div>
    );
}

export function EmptyValue() {
    return <span className="text-slate-500 dark:text-slate-400">Unavailable</span>;
}

export function JsonDetails({ label, value }: { label: string; value: unknown }) {
    if (value === null || value === undefined) {
        return <EmptyValue />;
    }
    return (
        <details className="rounded-lg border border-slate-200 bg-slate-50 px-2.5 py-2 dark:border-slate-800 dark:bg-slate-950/60">
            <summary className="cursor-pointer text-xs font-semibold text-slate-700 dark:text-slate-200">
                {label}
            </summary>
            <pre className="mt-2 max-h-64 overflow-auto rounded-md bg-white p-2 text-[11px] leading-relaxed whitespace-pre-wrap text-slate-800 dark:bg-slate-900 dark:text-slate-200">
                {JSON.stringify(value, null, 2)}
            </pre>
        </details>
    );
}

export function SkeletonRows({ rows = 5 }: { rows?: number }) {
    return (
        <div className="space-y-2" aria-hidden="true">
            {Array.from({ length: rows }, (_, index) => (
                <div key={index} className="h-12 animate-pulse rounded-lg bg-slate-100 dark:bg-slate-800/80" />
            ))}
        </div>
    );
}

export function ErrorPanel({ title, message }: { title: string; message: string }) {
    return (
        <div
            role="alert"
            className="rounded-xl border border-rose-200 bg-rose-50 px-3 py-3 dark:border-rose-900/70 dark:bg-rose-950/35"
        >
            <p className="text-sm font-semibold text-rose-900 dark:text-rose-100">{title}</p>
            <p className="mt-1 text-sm wrap-anywhere text-rose-800 dark:text-rose-200">{message}</p>
        </div>
    );
}
