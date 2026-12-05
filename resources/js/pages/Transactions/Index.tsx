import { Head, Link, router, usePage } from '@inertiajs/react';
import { BookOpen, CalendarClock, Layers, Plus, Search, X } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { ManageCloseModal } from '@/components/shared/ManageCloseModal';
import {
    STATUS_BADGE_STYLES,
    STATUS_LABELS,
    TYPE_BADGE_STYLES,
    TYPE_LABELS,
} from '@/components/transactions/constants';
import { SmartDateFilter } from '@/components/smart-date-filter/SmartDateFilter';
import type { DateRangeValue } from '@/components/smart-date-filter/types';
import { hasPositiveMoney, safeMoneyToMinorUnits } from '@/components/transactions/helpers';
import { useWorkspaceRealtime } from '@/hooks/useWorkspaceRealtime';
import { AppLayout } from '@/layouts/AppLayout';
import { formatMoney, getCurrencyMeta, minorUnitsToMoney } from '@/lib/money';
import {
    canClosePeriod,
    canDraftJournals,
    workspacePath,
    type AccountItem,
    type JournalEntrySummary,
    type JournalStatus,
    type SharedProps,
    type TransactionType,
} from '@/types/books';

interface TransactionsIndexProps {
    entries?: JournalEntrySummary[];
    accounts?: AccountItem[];
    initialView?: 'ledger' | 'general_ledger';
}

const EMPTY_ENTRIES: JournalEntrySummary[] = [];
const EMPTY_ACCOUNTS: AccountItem[] = [];

const STATUS_OPTIONS: JournalStatus[] = ['draft', 'posted', 'void'];
const TYPE_OPTIONS: TransactionType[] = ['journal', 'pay_in', 'pay_out', 'transfer'];
const ALL_DATES: DateRangeValue = { from: '', to: '', label: 'All dates' };

export default function TransactionsIndex({
    entries = EMPTY_ENTRIES,
    accounts = EMPTY_ACCOUNTS,
    initialView = 'ledger',
}: TransactionsIndexProps) {
    const { workspace } = usePage<SharedProps>().props;
    const slug = workspace?.slug ?? 'default';
    const currency = workspace?.functional_currency ?? 'PHP';
    const canDraft = canDraftJournals(workspace?.role);
    const allowClosePeriod = canClosePeriod(workspace?.role);

    const [viewMode, setViewMode] = useState<'ledger' | 'general_ledger'>(initialView);
    const [closeModalOpen, setCloseModalOpen] = useState(false);
    const [search, setSearch] = useState('');
    const [statusFilter, setStatusFilter] = useState<JournalStatus | 'all'>('all');
    const [typeFilter, setTypeFilter] = useState<TransactionType | 'all'>('all');
    const [accountFilter, setAccountFilter] = useState<string>('');
    const [dateRange, setDateRange] = useState<DateRangeValue>(ALL_DATES);
    const searchInputRef = useRef<HTMLInputElement>(null);

    useWorkspaceRealtime({
        events: ['journal.posted', 'journal.voided', 'journal.amended', 'period.closed', 'period.reopened'],
        isDirty: false,
    });

    // Bookkeeper keyboard shortcuts: '/' focuses search, 'n' opens New Transaction
    useEffect(() => {
        const onKeyDown = (e: KeyboardEvent) => {
            const target = e.target as HTMLElement | null;
            const inInput =
                target &&
                (target.tagName === 'INPUT' ||
                    target.tagName === 'TEXTAREA' ||
                    target.tagName === 'SELECT' ||
                    target.isContentEditable);
            if (inInput || e.metaKey || e.ctrlKey || e.altKey) return;

            if (e.key === '/') {
                e.preventDefault();
                searchInputRef.current?.focus();
            } else if ((e.key === 'n' || e.key === 'N') && canDraft) {
                e.preventDefault();
                router.visit(workspacePath(slug, '/transactions/new'));
            }
        };
        document.addEventListener('keydown', onKeyDown);
        return () => document.removeEventListener('keydown', onKeyDown);
    }, [canDraft, slug]);

    const filteredEntries = useMemo(() => {
        const q = search.trim().toLowerCase();
        return entries.filter((entry) => {
            if (statusFilter !== 'all' && entry.status !== statusFilter) return false;
            if (typeFilter !== 'all' && entry.transaction_type !== typeFilter) return false;
            if (dateRange?.from && entry.entry_date < dateRange.from) return false;
            if (dateRange?.to && entry.entry_date > dateRange.to) return false;
            if (accountFilter) {
                const hasAcct = entry.lines?.some((l) => l.account_id === accountFilter);
                if (!hasAcct) return false;
            }
            if (q) {
                const lineText = (entry.lines ?? [])
                    .map((l) => `${l.account_name ?? ''} ${l.account_number ?? ''} ${l.description ?? ''}`)
                    .join(' ');
                const haystack =
                    `${entry.entry_number} ${entry.description} ${entry.reference ?? ''} ${entry.party_name ?? ''} ${lineText}`.toLowerCase();
                if (!haystack.includes(q)) return false;
            }
            return true;
        });
    }, [entries, search, statusFilter, typeFilter, dateRange, accountFilter]);

    const generalLedgerGroups = useMemo(() => {
        const minor = getCurrencyMeta(currency).minorUnits;
        const groups = new Map<
            string,
            {
                accountId: string;
                accountNumber: string;
                accountName: string;
                debitMinor: bigint;
                creditMinor: bigint;
                rows: Array<{
                    entryId: string;
                    entryNumber: string;
                    entryDate: string;
                    status: JournalStatus;
                    description: string;
                    debit: string;
                    credit: string;
                }>;
            }
        >();

        for (const entry of filteredEntries) {
            if (entry.status !== 'posted') continue;
            for (const line of entry.lines ?? []) {
                if (accountFilter && line.account_id !== accountFilter) continue;
                const existing = groups.get(line.account_id) ?? {
                    accountId: line.account_id,
                    accountNumber: line.account_number ?? '',
                    accountName: line.account_name ?? 'Account',
                    debitMinor: 0n,
                    creditMinor: 0n,
                    rows: [],
                };
                existing.debitMinor += safeMoneyToMinorUnits(line.debit, minor);
                existing.creditMinor += safeMoneyToMinorUnits(line.credit, minor);
                existing.rows.push({
                    entryId: entry.id,
                    entryNumber: entry.entry_number,
                    entryDate: entry.entry_date,
                    status: entry.status,
                    description: line.description || entry.description,
                    debit: line.debit,
                    credit: line.credit,
                });
                groups.set(line.account_id, existing);
            }
        }

        return Array.from(groups.values())
            .sort(
                (a, b) => a.accountNumber.localeCompare(b.accountNumber) || a.accountName.localeCompare(b.accountName),
            )
            .map((g) => ({
                ...g,
                totalDebit: minorUnitsToMoney(g.debitMinor, minor),
                totalCredit: minorUnitsToMoney(g.creditMinor, minor),
            }));
    }, [filteredEntries, accountFilter, currency]);

    const hasActiveFilters = Boolean(
        search || statusFilter !== 'all' || typeFilter !== 'all' || accountFilter || dateRange.from || dateRange.to,
    );

    const clearFilters = () => {
        setSearch('');
        setStatusFilter('all');
        setTypeFilter('all');
        setAccountFilter('');
        setDateRange(ALL_DATES);
    };

    return (
        <AppLayout>
            <Head title="Ledger & Transactions" />
            <div className="min-h-dvh bg-[linear-gradient(135deg,var(--color-app-bg-start)_0%,var(--color-app-bg-mid)_50%,var(--color-app-bg-end)_100%)] p-4 sm:p-6">
                <div className="mx-auto max-w-7xl">
                    {/* Top Action Bar */}
                    <div className="mb-4 flex flex-wrap items-center justify-between gap-3">
                        <div>
                            <h1 className="text-xl font-bold text-[var(--color-app-text-navy)] dark:text-slate-100">
                                Ledger &amp; Transactions
                            </h1>
                            <p className="text-xs text-slate-600 dark:text-slate-400">
                                {workspace?.name ?? 'Workspace'} · Functional currency {currency}
                                {workspace?.closed_through ? ` · Closed through ${workspace.closed_through}` : ''}
                            </p>
                        </div>

                        <div className="flex items-center gap-2">
                            {/* View mode switch */}
                            <div className="inline-flex rounded-xl border border-slate-200 bg-white/90 p-1 shadow-xs dark:border-slate-700 dark:bg-slate-800">
                                <button
                                    type="button"
                                    onClick={() => setViewMode('ledger')}
                                    className={`inline-flex cursor-pointer items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-semibold transition-colors ${
                                        viewMode === 'ledger'
                                            ? 'bg-[var(--color-app-header-teal)] text-white'
                                            : 'text-slate-600 hover:text-slate-900 dark:text-slate-300 dark:hover:text-white'
                                    }`}
                                >
                                    <BookOpen className="h-3.5 w-3.5" />
                                    Transactions
                                </button>
                                <button
                                    type="button"
                                    onClick={() => setViewMode('general_ledger')}
                                    className={`inline-flex cursor-pointer items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-semibold transition-colors ${
                                        viewMode === 'general_ledger'
                                            ? 'bg-[var(--color-app-header-teal)] text-white'
                                            : 'text-slate-600 hover:text-slate-900 dark:text-slate-300 dark:hover:text-white'
                                    }`}
                                >
                                    <Layers className="h-3.5 w-3.5" />
                                    General Ledger
                                </button>
                            </div>

                            {allowClosePeriod && (
                                <button
                                    type="button"
                                    onClick={() => setCloseModalOpen(true)}
                                    className="inline-flex cursor-pointer items-center gap-1.5 rounded-xl border border-slate-200 bg-white/90 px-3.5 py-2 text-xs font-semibold text-slate-700 shadow-xs hover:bg-white dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
                                >
                                    <CalendarClock className="h-3.5 w-3.5 text-[var(--color-app-header-teal)]" />
                                    Period Lock
                                </button>
                            )}

                            {canDraft ? (
                                <Link
                                    href={workspacePath(slug, '/transactions/new')}
                                    className="inline-flex items-center gap-1.5 rounded-xl bg-[var(--color-app-header-teal)] px-4 py-2 text-sm font-semibold text-white shadow-sm transition-colors hover:bg-[#248f82]"
                                >
                                    <Plus className="h-4 w-4" />
                                    New Transaction
                                </Link>
                            ) : (
                                <span className="rounded-full border border-slate-200 bg-white/80 px-3 py-1.5 text-xs font-medium text-slate-600 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-300">
                                    Read-only ({workspace?.role ?? 'viewer'})
                                </span>
                            )}
                        </div>
                    </div>

                    {/* Main Teal-Header Card */}
                    <div className="overflow-hidden rounded-2xl bg-[var(--color-app-card)] shadow-[0_4px_24px_rgba(0,0,0,0.08)]">
                        <div className="flex flex-wrap items-center justify-between gap-2 bg-[var(--color-app-header-teal)] px-5 py-3.5 text-white">
                            <div className="flex items-center gap-2.5 text-sm font-semibold">
                                <BookOpen className="h-4 w-4" />
                                <span>
                                    {viewMode === 'ledger' ? 'Transactions Register' : 'General Ledger by Account'}
                                </span>
                            </div>
                            <span className="tabular-figures rounded-full bg-white/15 px-2.5 py-0.5 text-xs font-medium">
                                {filteredEntries.length} {filteredEntries.length === 1 ? 'entry' : 'entries'}
                            </span>
                        </div>

                        {/* Filter Toolbar */}
                        <div className="flex flex-wrap items-center gap-2.5 border-b border-slate-200 bg-slate-50/70 px-4 py-3 dark:border-slate-700 dark:bg-slate-800/70">
                            <div className="relative min-w-[220px] flex-1">
                                <Search className="pointer-events-none absolute top-1/2 left-3 h-4 w-4 -translate-y-1/2 text-slate-400" />
                                <input
                                    ref={searchInputRef}
                                    type="text"
                                    value={search}
                                    onChange={(e) => setSearch(e.target.value)}
                                    placeholder="Search entry #, memo, party, or account… (press /)"
                                    className="w-full rounded-lg border border-slate-200 bg-white py-1.5 pr-3 pl-9 text-sm text-slate-800 placeholder-slate-400 focus:border-[var(--color-app-header-teal)] focus:outline-none dark:border-slate-600 dark:bg-slate-900 dark:text-slate-100"
                                />
                            </div>

                            <SmartDateFilter value={dateRange} onChange={setDateRange} />

                            <select
                                aria-label="Filter by status"
                                value={statusFilter}
                                onChange={(e) => setStatusFilter(e.target.value as JournalStatus | 'all')}
                                className="rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-xs font-medium text-slate-700 focus:border-[var(--color-app-header-teal)] focus:outline-none dark:border-slate-600 dark:bg-slate-900 dark:text-slate-200"
                            >
                                <option value="all">All statuses</option>
                                {STATUS_OPTIONS.map((st) => (
                                    <option key={st} value={st}>
                                        {STATUS_LABELS[st]}
                                    </option>
                                ))}
                            </select>

                            <select
                                aria-label="Filter by transaction type"
                                value={typeFilter}
                                onChange={(e) => setTypeFilter(e.target.value as TransactionType | 'all')}
                                className="rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-xs font-medium text-slate-700 focus:border-[var(--color-app-header-teal)] focus:outline-none dark:border-slate-600 dark:bg-slate-900 dark:text-slate-200"
                            >
                                <option value="all">All types</option>
                                {TYPE_OPTIONS.map((tp) => (
                                    <option key={tp} value={tp}>
                                        {TYPE_LABELS[tp]}
                                    </option>
                                ))}
                            </select>

                            {accounts.length > 0 && (
                                <select
                                    aria-label="Filter by account"
                                    value={accountFilter}
                                    onChange={(e) => setAccountFilter(e.target.value)}
                                    className="max-w-[200px] rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-xs font-medium text-slate-700 focus:border-[var(--color-app-header-teal)] focus:outline-none dark:border-slate-600 dark:bg-slate-900 dark:text-slate-200"
                                >
                                    <option value="">All accounts</option>
                                    {accounts.map((acc) => (
                                        <option key={acc.id} value={acc.id}>
                                            {acc.account_number ? `${acc.account_number} · ` : ''}
                                            {acc.name}
                                        </option>
                                    ))}
                                </select>
                            )}

                            {hasActiveFilters && (
                                <button
                                    type="button"
                                    onClick={clearFilters}
                                    className="inline-flex cursor-pointer items-center gap-1 rounded-lg px-2.5 py-1.5 text-xs font-semibold text-[var(--color-app-header-teal)] hover:bg-teal-50 dark:hover:bg-slate-700"
                                >
                                    <X className="h-3.5 w-3.5" />
                                    Clear
                                </button>
                            )}
                        </div>

                        {/* Content */}
                        {viewMode === 'ledger' ? (
                            <div className="scroll-x-shadow overflow-x-auto">
                                <table className="w-full min-w-[780px] border-collapse text-sm">
                                    <thead>
                                        <tr className="border-b border-slate-200 bg-white text-[11px] font-semibold tracking-wider text-slate-500 uppercase dark:border-slate-700 dark:bg-slate-900/40 dark:text-slate-400">
                                            <th className="w-28 px-4 py-3 text-left">Date</th>
                                            <th className="w-32 px-4 py-3 text-left">Entry #</th>
                                            <th className="w-32 px-4 py-3 text-left">Type</th>
                                            <th className="px-4 py-3 text-left">Description &amp; Party</th>
                                            <th className="w-24 px-4 py-3 text-left">Status</th>
                                            <th className="w-36 px-4 py-3 text-right">Amount</th>
                                        </tr>
                                    </thead>
                                    <tbody>
                                        {filteredEntries.length === 0 ? (
                                            <tr>
                                                <td
                                                    colSpan={6}
                                                    className="px-4 py-12 text-center text-sm text-slate-500 dark:text-slate-400"
                                                >
                                                    No transactions match your filters.
                                                </td>
                                            </tr>
                                        ) : (
                                            filteredEntries.map((entry) => (
                                                <tr
                                                    key={entry.id}
                                                    onClick={() =>
                                                        router.visit(workspacePath(slug, `/transactions/${entry.id}`))
                                                    }
                                                    className="cursor-pointer border-b border-slate-100 transition-colors hover:bg-slate-50 dark:border-slate-800 dark:hover:bg-slate-800/60"
                                                >
                                                    <td className="tabular-figures px-4 py-3 font-mono text-xs text-slate-600 dark:text-slate-300">
                                                        {entry.entry_date}
                                                    </td>
                                                    <td className="tabular-figures px-4 py-3 font-mono text-xs font-semibold text-slate-800 dark:text-slate-200">
                                                        <Link
                                                            href={workspacePath(slug, `/transactions/${entry.id}`)}
                                                            onClick={(e) => e.stopPropagation()}
                                                            className="hover:text-[var(--color-app-header-teal)] hover:underline"
                                                        >
                                                            {entry.entry_number}
                                                        </Link>
                                                    </td>
                                                    <td className="px-4 py-3">
                                                        <span
                                                            className={`inline-flex rounded-full px-2 py-0.5 text-[11px] font-semibold ${TYPE_BADGE_STYLES[entry.transaction_type]}`}
                                                        >
                                                            {TYPE_LABELS[entry.transaction_type]}
                                                        </span>
                                                    </td>
                                                    <td className="px-4 py-3">
                                                        <div className="font-medium text-slate-900 dark:text-slate-100">
                                                            {entry.description}
                                                        </div>
                                                        <div className="mt-0.5 flex flex-wrap items-center gap-2 text-xs text-slate-500 dark:text-slate-400">
                                                            {entry.party_name && <span>{entry.party_name}</span>}
                                                            {entry.reference && (
                                                                <span className="font-mono text-[11px]">
                                                                    Ref: {entry.reference}
                                                                </span>
                                                            )}
                                                            <span className="tabular-figures text-[11px] text-slate-400">
                                                                {entry.line_count} lines
                                                            </span>
                                                        </div>
                                                    </td>
                                                    <td className="px-4 py-3">
                                                        <span
                                                            className={`inline-flex rounded-full px-2 py-0.5 text-[11px] font-semibold ${STATUS_BADGE_STYLES[entry.status]}`}
                                                        >
                                                            {STATUS_LABELS[entry.status]}
                                                        </span>
                                                    </td>
                                                    <td className="tabular-figures px-4 py-3 text-right font-mono">
                                                        {entry.currency_code &&
                                                        entry.currency_code.toUpperCase() !== currency.toUpperCase() ? (
                                                            <div>
                                                                <div className="text-sm font-semibold text-slate-900 dark:text-white">
                                                                    {formatMoney(
                                                                        entry.total_debit,
                                                                        entry.currency_code,
                                                                    )}{' '}
                                                                    {entry.currency_code.toUpperCase()}
                                                                </div>
                                                                {entry.functional_total_debit && (
                                                                    <div className="text-[11px] font-medium text-slate-500 dark:text-slate-400">
                                                                        {formatMoney(
                                                                            entry.functional_total_debit,
                                                                            currency,
                                                                        )}{' '}
                                                                        {currency.toUpperCase()}
                                                                    </div>
                                                                )}
                                                            </div>
                                                        ) : (
                                                            <span className="text-sm font-semibold text-slate-900 dark:text-white">
                                                                {formatMoney(entry.total_debit, currency)}
                                                            </span>
                                                        )}
                                                    </td>
                                                </tr>
                                            ))
                                        )}
                                    </tbody>
                                </table>
                            </div>
                        ) : (
                            <div className="divide-y divide-slate-200 dark:divide-slate-800">
                                {generalLedgerGroups.length === 0 ? (
                                    <div className="px-4 py-12 text-center text-sm text-slate-500 dark:text-slate-400">
                                        No ledger lines match your filters.
                                    </div>
                                ) : (
                                    generalLedgerGroups.map((group) => (
                                        <div key={group.accountId} className="p-4">
                                            <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
                                                <div className="flex items-center gap-2">
                                                    {group.accountNumber && (
                                                        <span className="tabular-figures rounded bg-slate-100 px-2 py-0.5 font-mono text-xs font-semibold text-slate-600 dark:bg-slate-800 dark:text-slate-300">
                                                            {group.accountNumber}
                                                        </span>
                                                    )}
                                                    <h2 className="text-sm font-semibold text-slate-900 dark:text-white">
                                                        {group.accountName}
                                                    </h2>
                                                </div>
                                                <div className="tabular-figures flex items-center gap-4 font-mono text-xs text-slate-600 dark:text-slate-300">
                                                    <span>Dr {formatMoney(group.totalDebit, currency)}</span>
                                                    <span>Cr {formatMoney(group.totalCredit, currency)}</span>
                                                </div>
                                            </div>
                                            <div className="scroll-x-shadow overflow-x-auto rounded-lg border border-slate-200 dark:border-slate-700">
                                                <table className="w-full min-w-[640px] border-collapse text-xs">
                                                    <thead>
                                                        <tr className="border-b border-slate-200 bg-slate-50 text-[10px] font-semibold tracking-wider text-slate-500 uppercase dark:border-slate-700 dark:bg-slate-800 dark:text-slate-400">
                                                            <th className="w-24 px-3 py-2 text-left">Date</th>
                                                            <th className="w-28 px-3 py-2 text-left">Entry #</th>
                                                            <th className="px-3 py-2 text-left">Description</th>
                                                            <th className="w-32 px-3 py-2 text-right">
                                                                Debit ({currency})
                                                            </th>
                                                            <th className="w-32 px-3 py-2 text-right">
                                                                Credit ({currency})
                                                            </th>
                                                        </tr>
                                                    </thead>
                                                    <tbody>
                                                        {group.rows.map((r, i) => (
                                                            <tr
                                                                key={`${r.entryId}-${i}`}
                                                                className="border-b border-slate-100 last:border-b-0 hover:bg-slate-50 dark:border-slate-800 dark:hover:bg-slate-800/50"
                                                            >
                                                                <td className="tabular-figures px-3 py-2 font-mono text-slate-600 dark:text-slate-300">
                                                                    {r.entryDate}
                                                                </td>
                                                                <td className="tabular-figures px-3 py-2 font-mono font-semibold">
                                                                    <Link
                                                                        href={workspacePath(
                                                                            slug,
                                                                            `/transactions/${r.entryId}`,
                                                                        )}
                                                                        className="text-[var(--color-app-header-teal)] hover:underline"
                                                                    >
                                                                        {r.entryNumber}
                                                                    </Link>
                                                                </td>
                                                                <td className="px-3 py-2 text-slate-700 dark:text-slate-200">
                                                                    {r.description}
                                                                </td>
                                                                <td className="tabular-figures px-3 py-2 text-right font-mono text-slate-800 dark:text-slate-100">
                                                                    {hasPositiveMoney(r.debit, currency)
                                                                        ? formatMoney(r.debit, currency)
                                                                        : '—'}
                                                                </td>
                                                                <td className="tabular-figures px-3 py-2 text-right font-mono text-slate-800 dark:text-slate-100">
                                                                    {hasPositiveMoney(r.credit, currency)
                                                                        ? formatMoney(r.credit, currency)
                                                                        : '—'}
                                                                </td>
                                                            </tr>
                                                        ))}
                                                    </tbody>
                                                </table>
                                            </div>
                                        </div>
                                    ))
                                )}
                            </div>
                        )}
                    </div>
                </div>
            </div>

            <ManageCloseModal open={closeModalOpen} onClose={() => setCloseModalOpen(false)} />
        </AppLayout>
    );
}
