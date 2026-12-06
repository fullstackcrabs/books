import { useEffect, useState } from 'react';
import { Modal } from '@/components/ui/Modal';
import { formatMoney } from '@/lib/money';
import type { LedgerRowData } from '@/types/books';

export interface MatchPreviewResult {
    can_merge: boolean;
    warnings: string[];
    canonical: LedgerRowData;
    duplicate: LedgerRowData;
}

interface MatchConfirmModalProps {
    transactions: [LedgerRowData, LedgerRowData];
    currency: string;
    isLoading: boolean;
    isPreviewing: boolean;
    onPreview: (canonicalId: string, duplicateId: string) => Promise<MatchPreviewResult>;
    onConfirm: (canonicalId: string, duplicateId: string, reason: string) => void;
    onCancel: () => void;
}

const TYPE_LABELS: Record<string, string> = {
    pay_in: 'Pay In',
    pay_out: 'Pay Out',
    journal: 'Journal',
    transfer: 'Transfer',
};

function rowDisplayAmount(row: LedgerRowData, currency: string): string {
    const raw =
        row.functional_total_debit && !/^0+(\.0+)?$/.test(row.functional_total_debit)
            ? row.functional_total_debit
            : !/^0+(\.0+)?$/.test(row.debit)
              ? row.debit
              : row.credit;
    return formatMoney(raw || '0.00', currency);
}

export default function MatchConfirmModal({
    transactions,
    currency,
    isLoading,
    isPreviewing,
    onPreview,
    onConfirm,
    onCancel,
}: MatchConfirmModalProps) {
    const [txA, txB] = transactions;
    const [canonicalId, setCanonicalId] = useState(txA.id);
    const [reason, setReason] = useState('');
    const [preview, setPreview] = useState<MatchPreviewResult | null>(null);
    const [previewError, setPreviewError] = useState<string | null>(null);

    useEffect(() => {
        setCanonicalId(txA.id);
        setReason('');
        setPreview(null);
        setPreviewError(null);
    }, [txA.id, txB.id]);

    const duplicateId = canonicalId === txA.id ? txB.id : txA.id;

    const runPreview = async () => {
        setPreviewError(null);
        try {
            const res = await onPreview(canonicalId, duplicateId);
            setPreview(res);
        } catch (err) {
            setPreview(null);
            setPreviewError(err instanceof Error ? err.message : 'Merge preview failed.');
        }
    };

    const handleClose = () => {
        if (!isLoading) onCancel();
    };

    return (
        <Modal
            open
            onClose={handleClose}
            title="Merge duplicate transactions"
            description="Lossless ledger action"
            mobile="fullscreen"
            size="lg"
            closeOnBackdrop={!isLoading}
            footer={
                <>
                    <button
                        type="button"
                        onClick={onCancel}
                        disabled={isLoading}
                        className="h-10 cursor-pointer rounded-md px-3 text-sm font-medium text-slate-600 transition hover:bg-slate-200 disabled:opacity-50 dark:text-slate-300 dark:hover:bg-slate-700"
                    >
                        Cancel
                    </button>
                    {preview?.can_merge ? (
                        <button
                            type="button"
                            data-testid="match-confirm-btn"
                            onClick={() => onConfirm(canonicalId, duplicateId, reason.trim())}
                            disabled={isLoading || reason.trim().length < 3}
                            className="h-10 cursor-pointer rounded-md bg-[var(--color-app-header-teal)] px-5 text-sm font-semibold text-white transition hover:opacity-95 disabled:cursor-not-allowed disabled:bg-slate-300 dark:disabled:bg-slate-700"
                        >
                            {isLoading ? 'Merging…' : 'Confirm merge'}
                        </button>
                    ) : (
                        <button
                            type="button"
                            data-testid="match-preview-btn"
                            onClick={runPreview}
                            disabled={isPreviewing || reason.trim().length < 3}
                            className="h-10 cursor-pointer rounded-md bg-slate-900 px-5 text-sm font-semibold text-white transition hover:bg-slate-800 disabled:cursor-not-allowed disabled:bg-slate-300 dark:bg-white dark:text-slate-900 dark:hover:bg-slate-100 dark:disabled:bg-slate-700"
                        >
                            {isPreviewing ? 'Checking…' : 'Run safety preview'}
                        </button>
                    )}
                </>
            }
        >
            <div className="space-y-5">
                <div>
                    <p className="text-xs font-medium text-slate-700 dark:text-slate-300">
                        Choose the canonical journal
                    </p>
                    <p className="mt-1 text-xs leading-5 text-slate-500">
                        Both journals remain auditable. The duplicate journal is voided/superseded with an audit link to
                        the canonical entry so reports count only the canonical transaction.
                    </p>
                </div>

                <div className="divide-y divide-slate-200 overflow-hidden rounded-lg border border-slate-200 dark:divide-slate-700 dark:border-slate-700">
                    {[txA, txB].map((tx, index) => {
                        const selected = canonicalId === tx.id;
                        return (
                            <label
                                key={tx.id}
                                className={`grid cursor-pointer grid-cols-[auto_1fr] gap-3 p-4 transition sm:grid-cols-[auto_1fr_auto] ${
                                    selected
                                        ? 'bg-teal-50 dark:bg-teal-950/30'
                                        : 'bg-white hover:bg-slate-50 dark:bg-slate-900 dark:hover:bg-slate-800'
                                }`}
                            >
                                <input
                                    type="radio"
                                    name="canonical-journal"
                                    value={tx.id}
                                    checked={selected}
                                    onChange={() => {
                                        setCanonicalId(tx.id);
                                        setPreview(null);
                                        setPreviewError(null);
                                    }}
                                    className="mt-1 h-4 w-4 shrink-0 accent-[var(--color-app-header-teal)]"
                                />
                                <span className="min-w-0">
                                    <span className="block text-[11px] font-semibold tracking-wider text-slate-500 uppercase">
                                        Transaction {index === 0 ? 'A' : 'B'} {selected ? '· canonical' : '· duplicate'}
                                    </span>
                                    <span className="mt-1 block truncate text-sm font-semibold text-slate-900 dark:text-white">
                                        {tx.description || tx.party_name || tx.entry_number}
                                    </span>
                                    <span className="mt-1 flex flex-wrap gap-x-2 text-xs text-slate-500">
                                        <span>{tx.entry_date}</span>
                                        <span>{tx.entry_number}</span>
                                        <span>{tx.party_name || 'Unknown Party'}</span>
                                        <span>{TYPE_LABELS[tx.transaction_type] ?? tx.transaction_type}</span>
                                    </span>
                                    <span className="tabular-figures mt-2 block font-mono text-sm font-semibold whitespace-nowrap text-slate-900 sm:hidden dark:text-white">
                                        {rowDisplayAmount(tx, currency)}
                                    </span>
                                </span>
                                <span className="tabular-figures hidden font-mono text-sm font-semibold whitespace-nowrap text-slate-900 sm:block dark:text-white">
                                    {rowDisplayAmount(tx, currency)}
                                </span>
                            </label>
                        );
                    })}
                </div>

                <label className="block text-xs font-medium text-slate-700 dark:text-slate-200">
                    Merge reason
                    <textarea
                        value={reason}
                        data-testid="match-reason-input"
                        onChange={(e) => {
                            setReason(e.target.value);
                            setPreview(null);
                        }}
                        rows={3}
                        placeholder="Explain why these journals represent the same economic event"
                        className="mt-2 w-full resize-none rounded-md border border-slate-300 bg-white p-3 text-sm outline-none transition focus:border-[var(--color-app-header-teal)] focus:ring-2 focus:ring-teal-600/15 dark:border-slate-700 dark:bg-slate-950"
                    />
                    <span className="mt-1 block text-xs font-normal text-slate-500">
                        Minimum 3 characters. Stored in the permanent audit history.
                    </span>
                </label>

                {previewError && (
                    <div className="rounded-md border border-rose-200 bg-rose-50 p-3 text-sm text-rose-800 dark:border-rose-900 dark:bg-rose-950/30 dark:text-rose-200">
                        {previewError}
                    </div>
                )}

                {preview && (
                    <div
                        className={`rounded-md border p-3 ${
                            preview.can_merge
                                ? 'border-emerald-200 bg-emerald-50 dark:border-emerald-900 dark:bg-emerald-950/30'
                                : 'border-rose-200 bg-rose-50 dark:border-rose-900 dark:bg-rose-950/30'
                        }`}
                    >
                        <p
                            className={`text-sm font-semibold ${
                                preview.can_merge
                                    ? 'text-emerald-800 dark:text-emerald-200'
                                    : 'text-rose-800 dark:text-rose-200'
                            }`}
                        >
                            {preview.can_merge ? 'Safety checks passed — ready to merge' : 'Merge is blocked'}
                        </p>
                        {preview.warnings.length > 0 && (
                            <ul className="mt-2 list-disc space-y-1 pl-4 text-xs text-slate-700 dark:text-slate-300">
                                {preview.warnings.map((w, idx) => (
                                    <li key={idx}>{w}</li>
                                ))}
                            </ul>
                        )}
                    </div>
                )}
            </div>
        </Modal>
    );
}
