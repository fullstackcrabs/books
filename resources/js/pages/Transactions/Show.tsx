import { Head, Link, router, usePage } from '@inertiajs/react';
import { ArrowLeft, Ban, Lock, RotateCcw, Save, Send, Trash2 } from 'lucide-react';
import { useMemo, useState } from 'react';
import { ConfirmModal } from '@/components/shared/ConfirmModal';
import { RealtimeBanner } from '@/components/shared/RealtimeBanner';
import {
    inputClass,
    labelClass,
    STATUS_BADGE_STYLES,
    STATUS_LABELS,
    TYPE_BADGE_STYLES,
    TYPE_LABELS,
} from '@/components/transactions/constants';
import {
    buildJournalPayloadLines,
    computeJournalBalance,
    createDraftKey,
    hasPositiveMoney,
    isInClosedPeriod,
    todayInTimezone,
    type JournalDraftLine,
} from '@/components/transactions/helpers';
import { JournalForm } from '@/components/transactions/JournalForm';
import { Modal } from '@/components/ui/Modal';
import { useToast } from '@/components/ui/Toast';
import { useWorkspaceRealtime } from '@/hooks/useWorkspaceRealtime';
import { AppLayout } from '@/layouts/AppLayout';
import {
    canDraftJournals,
    canPostJournals,
    workspacePath,
    type AccountItem,
    type DimensionOption,
    type JournalEntryDetail,
    type PartyOption,
    type SharedProps,
    type TaxCodeOption,
} from '@/types/books';

interface TransactionsShowProps {
    entry: JournalEntryDetail;
    accounts?: AccountItem[];
    parties?: PartyOption[];
    taxCodes?: TaxCodeOption[];
    dimensions?: DimensionOption[];
}

const EMPTY_ACCOUNTS: AccountItem[] = [];
const EMPTY_PARTIES: PartyOption[] = [];
const EMPTY_TAX_CODES: TaxCodeOption[] = [];
const EMPTY_DIMENSIONS: DimensionOption[] = [];

function toDraftLines(entry: JournalEntryDetail, functionalCurrency: string): JournalDraftLine[] {
    const entryCurrency = entry.currency_code || functionalCurrency;
    const isForeign = entryCurrency !== functionalCurrency;
    return (entry.lines ?? []).map((l, idx) => {
        const lineCurrency = l.currency_code || entryCurrency;
        const useForeign = isForeign && lineCurrency !== functionalCurrency;
        const rawDebit = useForeign && hasPositiveMoney(l.foreign_debit, lineCurrency) ? l.foreign_debit : l.debit;
        const rawCredit = useForeign && hasPositiveMoney(l.foreign_credit, lineCurrency) ? l.foreign_credit : l.credit;
        return {
            key: l.id ?? `line-${idx}`,
            account_id: l.account_id,
            description: l.description ?? '',
            debit: hasPositiveMoney(rawDebit, lineCurrency) ? rawDebit : '',
            credit: hasPositiveMoney(rawCredit, lineCurrency) ? rawCredit : '',
            party_id: l.party_id ?? '',
            tax_code_id: l.tax_code_id ?? '',
            dimension_id: l.dimension_id ?? '',
            currency_code: lineCurrency,
            exchange_rate: l.exchange_rate || '1',
            foreign_debit: l.foreign_debit,
            foreign_credit: l.foreign_credit,
            original_debit: l.debit,
            original_credit: l.credit,
        };
    });
}

export default function TransactionsShow({
    entry,
    accounts = EMPTY_ACCOUNTS,
    parties = EMPTY_PARTIES,
    taxCodes = EMPTY_TAX_CODES,
    dimensions = EMPTY_DIMENSIONS,
}: TransactionsShowProps) {
    const { workspace } = usePage<SharedProps>().props;
    const { showToast } = useToast();

    const slug = workspace?.slug ?? 'default';
    const functionalCurrency = workspace?.functional_currency ?? 'PHP';
    const currency = entry.currency_code || functionalCurrency;
    const canDraft = canDraftJournals(workspace?.role);
    const canPost = canPostJournals(workspace?.role);

    const isDraft = entry.status === 'draft';
    const isPosted = entry.status === 'posted';
    const isVoid = entry.status === 'void';
    const editable = isDraft && canDraft;

    const entryExchangeRate = entry.lines?.[0]?.exchange_rate || '1';

    const [entryDate, setEntryDate] = useState(entry.entry_date);
    const [reference, setReference] = useState(entry.reference ?? '');
    const [description, setDescription] = useState(entry.description);
    const [lines, setLines] = useState<JournalDraftLine[]>(() => toDraftLines(entry, functionalCurrency));
    const [isDirty, setIsDirty] = useState(false);
    const [isBusy, setIsBusy] = useState(false);
    const [confirmAction, setConfirmAction] = useState<'delete' | 'void' | null>(null);
    const [amendOpen, setAmendOpen] = useState(false);
    const [amendmentDate, setAmendmentDate] = useState(() => todayInTimezone(workspace?.timezone));
    const [amendReason, setAmendReason] = useState('');

    const periodLocked = isInClosedPeriod(entryDate, workspace?.closed_through);
    const canVoid = isPosted && canPost && !periodLocked && !entry.reverses_journal_id && !entry.reversed_by_journal_id;
    const balance = useMemo(() => computeJournalBalance(lines, currency), [lines, currency]);

    const { hasPendingUpdate, lastEvent, refreshNow, dismissUpdate } = useWorkspaceRealtime({
        events: ['journal.posted', 'journal.voided', 'journal.amended', 'period.closed', 'period.reopened'],
        isDirty,
    });

    const handleSaveDraft = () => {
        if (!editable || !description.trim() || periodLocked) return;
        setIsBusy(true);
        const payloadLines = buildJournalPayloadLines({
            lines,
            entryCurrency: currency,
            functionalCurrency,
            exchangeRate: entryExchangeRate,
        }).map((l) => ({ ...l }));

        router.put(
            workspacePath(slug, `/transactions/${entry.id}`),
            {
                entry_date: entryDate,
                description: description.trim(),
                reference: reference.trim() || null,
                currency_code: currency,
                exchange_rate: currency !== functionalCurrency ? entryExchangeRate : null,
                lines: payloadLines,
            },
            {
                preserveScroll: true,
                onSuccess: () => {
                    setIsDirty(false);
                    showToast('Draft updated', { icon: 'success' });
                },
                onError: () => showToast('Could not update draft', { icon: 'error' }),
                onFinish: () => setIsBusy(false),
            },
        );
    };

    const handlePostEntry = () => {
        if (!canPost || !isDraft || isDirty || !balance.isBalanced || periodLocked) return;
        setIsBusy(true);
        router.post(
            workspacePath(slug, `/transactions/${entry.id}/post`),
            {},
            {
                preserveScroll: true,
                onSuccess: () => showToast('Entry posted to ledger', { icon: 'success' }),
                onError: () => showToast('Could not post entry', { icon: 'error' }),
                onFinish: () => setIsBusy(false),
            },
        );
    };

    const handleAmendSubmit = (e: React.FormEvent) => {
        e.preventDefault();
        if (!canPost || !isPosted || !amendmentDate || !amendReason.trim()) return;
        setIsBusy(true);
        router.post(
            workspacePath(slug, `/transactions/${entry.id}/amend`),
            {
                amendment_date: amendmentDate,
                reason: amendReason.trim(),
            },
            {
                preserveScroll: true,
                onSuccess: () => {
                    setAmendOpen(false);
                    setAmendReason('');
                    showToast('Amendment / reversing entry created', { icon: 'success' });
                },
                onError: () => showToast('Could not amend entry', { icon: 'error' }),
                onFinish: () => setIsBusy(false),
            },
        );
    };

    const handleConfirmedAction = () => {
        if (!confirmAction) return;
        setIsBusy(true);
        const onFinish = () => {
            setIsBusy(false);
            setConfirmAction(null);
        };

        if (confirmAction === 'delete') {
            router.delete(workspacePath(slug, `/transactions/${entry.id}`), {
                onSuccess: () => showToast('Draft deleted', { icon: 'success' }),
                onError: () => showToast('Could not delete draft', { icon: 'error' }),
                onFinish,
            });
            return;
        }

        router.post(
            workspacePath(slug, `/transactions/${entry.id}/void`),
            {},
            {
                preserveScroll: true,
                onSuccess: () => showToast('Entry voided', { icon: 'success' }),
                onError: () => showToast('Could not void entry', { icon: 'error' }),
                onFinish,
            },
        );
    };

    return (
        <AppLayout>
            <Head title={`${entry.entry_number} · ${entry.description}`} />
            <div className="min-h-dvh bg-[linear-gradient(135deg,var(--color-app-bg-start)_0%,var(--color-app-bg-mid)_50%,var(--color-app-bg-end)_100%)] p-4 sm:p-6">
                <div className="mx-auto max-w-5xl">
                    <div className="mb-4 flex items-center justify-between">
                        <Link
                            href={workspacePath(slug, '/transactions')}
                            className="inline-flex items-center gap-1.5 text-sm font-medium text-[var(--color-app-text-navy)] hover:text-[var(--color-app-header-teal)] dark:text-slate-200"
                        >
                            <ArrowLeft className="h-4 w-4" />
                            Back to Ledger
                        </Link>
                    </div>

                    <RealtimeBanner
                        visible={hasPendingUpdate}
                        lastEvent={lastEvent}
                        onRefresh={refreshNow}
                        onDismiss={dismissUpdate}
                    />

                    <div className="overflow-hidden rounded-2xl bg-[var(--color-app-card)] shadow-[0_4px_24px_rgba(0,0,0,0.08)]">
                        {/* Header */}
                        <div className="flex flex-wrap items-center justify-between gap-3 bg-[var(--color-app-header-teal)] px-5 py-4 text-white">
                            <div className="flex flex-wrap items-center gap-2.5">
                                <span className="tabular-figures font-mono text-base font-bold">
                                    {entry.entry_number}
                                </span>
                                <span
                                    className={`rounded-full px-2.5 py-0.5 text-xs font-semibold ${TYPE_BADGE_STYLES[entry.transaction_type]}`}
                                >
                                    {TYPE_LABELS[entry.transaction_type]}
                                </span>
                                <span
                                    className={`rounded-full px-2.5 py-0.5 text-xs font-semibold ${STATUS_BADGE_STYLES[entry.status]}`}
                                >
                                    {STATUS_LABELS[entry.status]}
                                </span>
                            </div>
                            <span className="tabular-figures text-xs text-white/80">
                                {entry.entry_date} · {currency}
                                {currency !== functionalCurrency ? ` @ ${entryExchangeRate}` : ''}
                            </span>
                        </div>

                        <div className="space-y-5 p-5">
                            {/* Immutability / Reversal / Void Banners */}
                            {isPosted && (
                                <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-emerald-200 bg-emerald-50/70 px-4 py-3 text-xs text-emerald-900 dark:border-emerald-900/50 dark:bg-emerald-950/25 dark:text-emerald-200">
                                    <div className="flex items-center gap-2">
                                        <Lock className="h-4 w-4 shrink-0" />
                                        <span>
                                            Posted entry is immutable. To amend, create a reversing entry or void it.
                                        </span>
                                    </div>
                                    {entry.reversed_by_journal_id && (
                                        <Link
                                            href={workspacePath(slug, `/transactions/${entry.reversed_by_journal_id}`)}
                                            className="font-mono font-semibold underline"
                                        >
                                            Reversed by {entry.reversed_by_entry_number ?? 'entry'}
                                        </Link>
                                    )}
                                </div>
                            )}

                            {entry.reverses_journal_id && (
                                <div className="flex items-center justify-between rounded-xl border border-indigo-200 bg-indigo-50/70 px-4 py-2.5 text-xs text-indigo-900 dark:border-indigo-900/50 dark:bg-indigo-950/25 dark:text-indigo-200">
                                    <span>This is a reversing journal entry.</span>
                                    <Link
                                        href={workspacePath(slug, `/transactions/${entry.reverses_journal_id}`)}
                                        className="font-mono font-semibold underline"
                                    >
                                        View original {entry.reverses_entry_number ?? 'entry'}
                                    </Link>
                                </div>
                            )}

                            {isVoid && (
                                <div className="flex items-center gap-2 rounded-xl border border-red-200 bg-red-50 px-4 py-3 text-xs font-medium text-red-700 dark:border-red-900/50 dark:bg-red-950/30 dark:text-red-300">
                                    <Ban className="h-4 w-4 shrink-0" />
                                    <span>
                                        This journal entry was voided{entry.voided_at ? ` on ${entry.voided_at}` : ''}{' '}
                                        and cannot be modified.
                                    </span>
                                </div>
                            )}

                            {/* Metadata Fields */}
                            <div className="grid grid-cols-1 gap-4 sm:grid-cols-3">
                                <div>
                                    <label htmlFor="show-date" className={labelClass}>
                                        Entry Date
                                    </label>
                                    <input
                                        id="show-date"
                                        type="date"
                                        value={entryDate}
                                        disabled={!editable}
                                        onChange={(e) => {
                                            setEntryDate(e.target.value);
                                            setIsDirty(true);
                                        }}
                                        className={`${inputClass} tabular-figures font-mono disabled:opacity-75`}
                                    />
                                </div>
                                <div>
                                    <label htmlFor="show-ref" className={labelClass}>
                                        Reference
                                    </label>
                                    <input
                                        id="show-ref"
                                        type="text"
                                        value={reference}
                                        disabled={!editable}
                                        onChange={(e) => {
                                            setReference(e.target.value);
                                            setIsDirty(true);
                                        }}
                                        placeholder="—"
                                        className={`${inputClass} font-mono disabled:opacity-75`}
                                    />
                                </div>
                                <div>
                                    <span className={labelClass}>Party</span>
                                    <div className="rounded-md border border-slate-200 bg-slate-50 px-3 py-2 text-sm text-slate-700 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200">
                                        {entry.party_name || '—'}
                                    </div>
                                </div>
                            </div>

                            <div>
                                <label htmlFor="show-desc" className={labelClass}>
                                    Description
                                </label>
                                <input
                                    id="show-desc"
                                    type="text"
                                    value={description}
                                    disabled={!editable}
                                    onChange={(e) => {
                                        setDescription(e.target.value);
                                        setIsDirty(true);
                                    }}
                                    className={`${inputClass} disabled:opacity-75`}
                                />
                            </div>

                            {/* Journal Lines */}
                            <JournalForm
                                lines={lines}
                                accounts={accounts}
                                parties={parties}
                                taxCodes={taxCodes}
                                dimensions={dimensions}
                                currency={currency}
                                readOnly={!editable}
                                onUpdateLine={(key, field, value) => {
                                    setLines((prev) => prev.map((l) => (l.key === key ? { ...l, [field]: value } : l)));
                                    setIsDirty(true);
                                }}
                                onAddLine={() => {
                                    setLines((prev) => [
                                        ...prev,
                                        {
                                            key: createDraftKey('jl'),
                                            account_id: '',
                                            description: '',
                                            debit: '',
                                            credit: '',
                                            party_id: '',
                                            tax_code_id: '',
                                            dimension_id: '',
                                            currency_code: currency,
                                            exchange_rate: entryExchangeRate,
                                        },
                                    ]);
                                    setIsDirty(true);
                                }}
                                onCopyLine={(key) => {
                                    setLines((prev) => {
                                        const idx = prev.findIndex((l) => l.key === key);
                                        if (idx === -1) return prev;
                                        return [
                                            ...prev.slice(0, idx + 1),
                                            { ...prev[idx], key: createDraftKey('jl') },
                                            ...prev.slice(idx + 1),
                                        ];
                                    });
                                    setIsDirty(true);
                                }}
                                onRemoveLine={(key) => {
                                    setLines((prev) => (prev.length <= 2 ? prev : prev.filter((l) => l.key !== key)));
                                    setIsDirty(true);
                                }}
                            />

                            {/* Action Footer */}
                            <div className="flex flex-wrap items-center justify-between gap-3 border-t border-slate-200 pt-4 dark:border-slate-700">
                                <div className="flex items-center gap-3">
                                    {editable && (
                                        <button
                                            type="button"
                                            disabled={isBusy}
                                            onClick={() => setConfirmAction('delete')}
                                            className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg border border-red-200 bg-white px-3.5 py-2 text-xs font-semibold text-red-600 hover:bg-red-50 dark:border-red-900/60 dark:bg-slate-800 dark:text-red-400"
                                        >
                                            <Trash2 className="h-3.5 w-3.5" />
                                            Delete Draft
                                        </button>
                                    )}
                                    {isDraft && isDirty && (
                                        <span className="text-xs font-medium text-amber-600 dark:text-amber-400">
                                            Save draft changes before posting
                                        </span>
                                    )}
                                </div>

                                <div className="flex flex-wrap items-center gap-2.5">
                                    {editable && (
                                        <button
                                            type="button"
                                            disabled={isBusy || !description.trim() || periodLocked}
                                            onClick={handleSaveDraft}
                                            className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg border border-slate-300 bg-white px-4 py-2 text-sm font-semibold text-slate-800 hover:bg-slate-50 disabled:cursor-not-allowed disabled:opacity-50 dark:border-slate-600 dark:bg-slate-700 dark:text-slate-100"
                                        >
                                            <Save className="h-4 w-4" />
                                            Save Draft
                                        </button>
                                    )}
                                    {isDraft && canPost && (
                                        <button
                                            type="button"
                                            disabled={isBusy || isDirty || !balance.isBalanced || periodLocked}
                                            onClick={handlePostEntry}
                                            className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg bg-[var(--color-app-header-teal)] px-4 py-2 text-sm font-semibold text-white hover:bg-[#248f82] disabled:cursor-not-allowed disabled:opacity-50"
                                        >
                                            <Send className="h-4 w-4" />
                                            Post Entry
                                        </button>
                                    )}
                                    {isPosted && canPost && !entry.reversed_by_journal_id && (
                                        <>
                                            <button
                                                type="button"
                                                disabled={isBusy}
                                                onClick={() => setAmendOpen(true)}
                                                className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg border border-indigo-200 bg-indigo-50 px-3.5 py-2 text-sm font-semibold text-indigo-700 hover:bg-indigo-100 dark:border-indigo-800 dark:bg-indigo-950/40 dark:text-indigo-300"
                                            >
                                                <RotateCcw className="h-4 w-4" />
                                                Reverse / Amend
                                            </button>
                                            {canVoid && (
                                                <button
                                                    type="button"
                                                    disabled={isBusy}
                                                    onClick={() => setConfirmAction('void')}
                                                    className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg border border-red-200 bg-white px-3.5 py-2 text-sm font-semibold text-red-600 hover:bg-red-50 dark:border-red-900/60 dark:bg-slate-800 dark:text-red-400"
                                                >
                                                    <Ban className="h-4 w-4" />
                                                    Void Entry
                                                </button>
                                            )}
                                        </>
                                    )}
                                </div>
                            </div>
                        </div>
                    </div>
                </div>
            </div>

            <Modal
                open={amendOpen}
                onClose={() => setAmendOpen(false)}
                title={`Reverse / Amend ${entry.entry_number}`}
                size="sm"
            >
                <form onSubmit={handleAmendSubmit} className="space-y-4">
                    <p className="text-xs text-slate-600 dark:text-slate-400">
                        Creates a linked reversing entry on the amendment date, preserving the original posted entry for
                        audit history.
                    </p>
                    <div>
                        <label htmlFor="amend-date" className={labelClass}>
                            Amendment Date *
                        </label>
                        <input
                            id="amend-date"
                            type="date"
                            value={amendmentDate}
                            onChange={(e) => setAmendmentDate(e.target.value)}
                            required
                            className={`${inputClass} tabular-figures font-mono`}
                        />
                    </div>
                    <div>
                        <label htmlFor="amend-reason" className={labelClass}>
                            Reason *
                        </label>
                        <textarea
                            id="amend-reason"
                            value={amendReason}
                            onChange={(e) => setAmendReason(e.target.value)}
                            placeholder="Explain why this posted entry is being reversed/amended…"
                            required
                            rows={3}
                            className={inputClass}
                        />
                    </div>
                    <div className="flex justify-end gap-2 pt-2">
                        <button
                            type="button"
                            onClick={() => setAmendOpen(false)}
                            className="cursor-pointer rounded-lg border border-slate-200 bg-white px-4 py-2 text-sm font-semibold text-slate-700 hover:bg-slate-50 dark:border-slate-600 dark:bg-slate-700 dark:text-slate-200"
                        >
                            Cancel
                        </button>
                        <button
                            type="submit"
                            disabled={isBusy || !amendmentDate || !amendReason.trim()}
                            className="cursor-pointer rounded-lg bg-[var(--color-app-header-teal)] px-4 py-2 text-sm font-semibold text-white hover:bg-[#248f82] disabled:cursor-not-allowed disabled:opacity-50"
                        >
                            {isBusy ? 'Amending…' : 'Create Reversal'}
                        </button>
                    </div>
                </form>
            </Modal>

            <ConfirmModal
                open={confirmAction !== null}
                onCancel={() => setConfirmAction(null)}
                onConfirm={handleConfirmedAction}
                title={confirmAction === 'delete' ? 'Delete draft journal entry?' : `Void ${entry.entry_number}?`}
                message={
                    confirmAction === 'delete'
                        ? 'This permanently removes the unposted draft entry.'
                        : 'Voiding marks this posted entry as void permanently and cannot be undone.'
                }
                confirmLabel={confirmAction === 'delete' ? 'Delete Draft' : 'Void Entry'}
                destructive
                isLoading={isBusy}
            />
        </AppLayout>
    );
}
