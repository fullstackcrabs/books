import { router, usePage } from '@inertiajs/react';
import { CalendarClock, Lock, LockOpen } from 'lucide-react';
import { useEffect, useState } from 'react';
import { inputClass, labelClass } from '@/components/transactions/constants';
import { todayInTimezone } from '@/components/transactions/helpers';
import { Modal } from '@/components/ui/Modal';
import { useToast } from '@/components/ui/Toast';
import { canClosePeriod, canReopenPeriod, workspacePath, type SharedProps } from '@/types/books';

interface ManageCloseModalProps {
    open: boolean;
    onClose: () => void;
}

function previousDayIso(isoDate: string): string | undefined {
    const parts = isoDate.split('-').map((p) => Number.parseInt(p, 10));
    if (parts.length !== 3 || parts.some((n) => Number.isNaN(n))) return undefined;
    const d = new Date(Date.UTC(parts[0], parts[1] - 1, parts[2] - 1));
    return d.toISOString().slice(0, 10);
}

export function ManageCloseModal({ open, onClose }: ManageCloseModalProps) {
    const { workspace } = usePage<SharedProps>().props;
    const { showToast } = useToast();

    const slug = workspace?.slug ?? 'default';
    const currentClosedThrough = workspace?.closed_through ?? null;
    const allowClose = canClosePeriod(workspace?.role);
    const allowReopen = canReopenPeriod(workspace?.role);

    const [mode, setMode] = useState<'close' | 'reopen'>('close');
    const [closedThrough, setClosedThrough] = useState(
        () => currentClosedThrough || todayInTimezone(workspace?.timezone),
    );
    const [newClosedThrough, setNewClosedThrough] = useState('');
    const [reopenReason, setReopenReason] = useState('');
    const [isBusy, setIsBusy] = useState(false);

    useEffect(() => {
        if (!open) return;
        setMode('close');
        setClosedThrough(currentClosedThrough || todayInTimezone(workspace?.timezone));
        setNewClosedThrough('');
        setReopenReason('');
    }, [open, currentClosedThrough, workspace?.timezone]);

    const maxReopenDate = currentClosedThrough ? previousDayIso(currentClosedThrough) : undefined;
    const reopenDateInvalid = Boolean(
        newClosedThrough.trim() && currentClosedThrough && newClosedThrough.trim() >= currentClosedThrough,
    );

    const handleClosePeriod = (e: React.FormEvent) => {
        e.preventDefault();
        if (!allowClose || !closedThrough) return;
        setIsBusy(true);
        router.post(
            workspacePath(slug, '/periods/close'),
            { closed_through: closedThrough },
            {
                preserveScroll: true,
                onSuccess: () => {
                    showToast(`Books closed through ${closedThrough}`, { icon: 'success' });
                    onClose();
                },
                onError: () => showToast('Could not close accounting period', { icon: 'error' }),
                onFinish: () => setIsBusy(false),
            },
        );
    };

    const handleReopenPeriod = (e: React.FormEvent) => {
        e.preventDefault();
        if (!allowReopen || !reopenReason.trim() || reopenDateInvalid) return;
        setIsBusy(true);
        router.post(
            workspacePath(slug, '/periods/reopen'),
            {
                new_closed_through: newClosedThrough.trim() || null,
                reason: reopenReason.trim(),
            },
            {
                preserveScroll: true,
                onSuccess: () => {
                    showToast(
                        newClosedThrough.trim()
                            ? `Books reopened to ${newClosedThrough.trim()}`
                            : 'Accounting period lock cleared',
                        { icon: 'success' },
                    );
                    setReopenReason('');
                    onClose();
                },
                onError: () => showToast('Could not reopen accounting period', { icon: 'error' }),
                onFinish: () => setIsBusy(false),
            },
        );
    };

    return (
        <Modal open={open} onClose={onClose} title="Manage Accounting Period Lock" size="md">
            <div className="space-y-4">
                <div className="flex items-center justify-between rounded-xl border border-slate-200 bg-slate-50 px-4 py-3 dark:border-slate-700 dark:bg-slate-800/80">
                    <div className="flex items-center gap-2.5">
                        <CalendarClock className="h-4 w-4 text-[var(--color-app-header-teal)]" />
                        <div>
                            <div className="text-xs font-semibold text-slate-700 dark:text-slate-200">
                                Current Books Closed Through
                            </div>
                            <div className="tabular-figures font-mono text-sm font-bold text-slate-900 dark:text-white">
                                {currentClosedThrough ?? 'No period lock set'}
                            </div>
                        </div>
                    </div>
                    <span className="rounded-full bg-slate-200/80 px-2.5 py-0.5 text-[11px] font-medium text-slate-600 dark:bg-slate-700 dark:text-slate-300">
                        {workspace?.timezone ?? 'Asia/Manila'}
                    </span>
                </div>

                {allowClose && allowReopen && currentClosedThrough && (
                    <div className="grid grid-cols-2 gap-2 rounded-xl bg-slate-100 p-1 dark:bg-slate-800">
                        <button
                            type="button"
                            onClick={() => setMode('close')}
                            className={`flex cursor-pointer items-center justify-center gap-1.5 rounded-lg py-1.5 text-xs font-semibold transition-colors ${
                                mode === 'close'
                                    ? 'bg-white text-slate-900 shadow-sm dark:bg-slate-700 dark:text-white'
                                    : 'text-slate-600 hover:text-slate-900 dark:text-slate-400'
                            }`}
                        >
                            <Lock className="h-3.5 w-3.5" />
                            Close Period
                        </button>
                        <button
                            type="button"
                            onClick={() => setMode('reopen')}
                            className={`flex cursor-pointer items-center justify-center gap-1.5 rounded-lg py-1.5 text-xs font-semibold transition-colors ${
                                mode === 'reopen'
                                    ? 'bg-white text-slate-900 shadow-sm dark:bg-slate-700 dark:text-white'
                                    : 'text-slate-600 hover:text-slate-900 dark:text-slate-400'
                            }`}
                        >
                            <LockOpen className="h-3.5 w-3.5" />
                            Reopen Period (Owner)
                        </button>
                    </div>
                )}

                {mode === 'close' ? (
                    <form onSubmit={handleClosePeriod} className="space-y-4">
                        <p className="text-xs text-slate-600 dark:text-slate-400">
                            Closing prevents creating, editing, posting, or voiding journal entries dated on or before
                            the close date. You can only advance the close date forward.
                        </p>
                        <div>
                            <label htmlFor="close-date" className={labelClass}>
                                Close Books Through *
                            </label>
                            <input
                                id="close-date"
                                type="date"
                                value={closedThrough}
                                min={currentClosedThrough ?? undefined}
                                onChange={(e) => setClosedThrough(e.target.value)}
                                required
                                className={`${inputClass} tabular-figures font-mono`}
                            />
                        </div>
                        <div className="flex justify-end gap-2 pt-2">
                            <button
                                type="button"
                                onClick={onClose}
                                className="cursor-pointer rounded-lg border border-slate-200 bg-white px-4 py-2 text-sm font-semibold text-slate-700 hover:bg-slate-50 dark:border-slate-600 dark:bg-slate-700 dark:text-slate-200"
                            >
                                Cancel
                            </button>
                            <button
                                type="submit"
                                disabled={isBusy || !allowClose || !closedThrough}
                                className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg bg-[var(--color-app-header-teal)] px-4 py-2 text-sm font-semibold text-white hover:bg-[#248f82] disabled:cursor-not-allowed disabled:opacity-50"
                            >
                                <Lock className="h-4 w-4" />
                                {isBusy ? 'Closing…' : 'Close Period'}
                            </button>
                        </div>
                    </form>
                ) : (
                    <form onSubmit={handleReopenPeriod} className="space-y-4">
                        <p className="text-xs text-amber-700 dark:text-amber-300">
                            Owner-only action. Reopening a closed period is recorded in the workspace audit log with
                            your reason.
                        </p>
                        <div>
                            <label htmlFor="reopen-date" className={labelClass}>
                                New Close Date (leave blank to unlock all dates)
                            </label>
                            <input
                                id="reopen-date"
                                type="date"
                                value={newClosedThrough}
                                max={maxReopenDate}
                                onChange={(e) => setNewClosedThrough(e.target.value)}
                                className={`${inputClass} tabular-figures font-mono`}
                            />
                            {reopenDateInvalid && (
                                <p className="mt-1 text-xs font-medium text-red-600 dark:text-red-400">
                                    New close date must be strictly earlier than {currentClosedThrough}.
                                </p>
                            )}
                        </div>
                        <div>
                            <label htmlFor="reopen-reason" className={labelClass}>
                                Audit Reason *
                            </label>
                            <textarea
                                id="reopen-reason"
                                value={reopenReason}
                                onChange={(e) => setReopenReason(e.target.value)}
                                placeholder="e.g. Post late Q3 auditor adjusting entry…"
                                maxLength={500}
                                required
                                rows={3}
                                className={inputClass}
                            />
                        </div>
                        <div className="flex justify-end gap-2 pt-2">
                            <button
                                type="button"
                                onClick={onClose}
                                className="cursor-pointer rounded-lg border border-slate-200 bg-white px-4 py-2 text-sm font-semibold text-slate-700 hover:bg-slate-50 dark:border-slate-600 dark:bg-slate-700 dark:text-slate-200"
                            >
                                Cancel
                            </button>
                            <button
                                type="submit"
                                disabled={isBusy || !allowReopen || !reopenReason.trim() || reopenDateInvalid}
                                className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg bg-amber-600 px-4 py-2 text-sm font-semibold text-white hover:bg-amber-700 disabled:cursor-not-allowed disabled:opacity-50"
                            >
                                <LockOpen className="h-4 w-4" />
                                {isBusy ? 'Reopening…' : 'Reopen Period'}
                            </button>
                        </div>
                    </form>
                )}
            </div>
        </Modal>
    );
}
