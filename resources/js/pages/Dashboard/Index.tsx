import { Head, Link, usePage } from '@inertiajs/react';
import { ArrowRight, BookOpen, FileSpreadsheet, Landmark, Plus, Scale, Wallet } from 'lucide-react';
import { STATUS_BADGE_STYLES, STATUS_LABELS } from '@/components/transactions/constants';
import { safeMoneyToMinorUnits } from '@/components/transactions/helpers';
import { useWorkspaceRealtime } from '@/hooks/useWorkspaceRealtime';
import { AppLayout } from '@/layouts/AppLayout';
import { formatMoney, getCurrencyMeta } from '@/lib/money';
import { canDraftJournals, workspacePath, type DashboardSummaryData, type SharedProps } from '@/types/books';

interface DashboardPageProps extends SharedProps {
    summary?: DashboardSummaryData;
}

const EMPTY_SUMMARY: DashboardSummaryData = {
    cash_on_hand: '0.00',
    mtd_net_income: '0.00',
    mtd_revenue: '0.00',
    mtd_expenses: '0.00',
    draft_journal_count: 0,
    in_progress_reconciliations: 0,
    recent_transactions: [],
};

export default function DashboardIndex({ summary = EMPTY_SUMMARY }: DashboardPageProps) {
    const { workspace } = usePage<SharedProps>().props;
    const slug = workspace?.slug ?? 'default';
    const currency = workspace?.functional_currency ?? 'PHP';
    const minor = getCurrencyMeta(currency).minorUnits;
    const allowDraft = canDraftJournals(workspace?.role);

    useWorkspaceRealtime({
        events: [
            'journal.posted',
            'journal.voided',
            'journal.amended',
            'reconciliation.updated',
            'reconciliation.finalized',
            'period.closed',
            'period.reopened',
        ],
        isDirty: false,
    });

    const netIncomeMinor = safeMoneyToMinorUnits(summary.mtd_net_income, minor);
    const netIncomeTone =
        netIncomeMinor > 0n
            ? 'text-emerald-600 dark:text-emerald-400'
            : netIncomeMinor < 0n
              ? 'text-red-600 dark:text-red-400'
              : 'text-slate-900 dark:text-white';

    return (
        <AppLayout>
            <Head title="Overview" />

            <div className="mx-auto max-w-6xl px-4 py-6 sm:px-6 lg:px-8">
                {/* Header */}
                <div className="mb-6 flex flex-wrap items-center justify-between gap-4">
                    <div>
                        <h1 className="text-xl font-bold text-[#1e3a5f] dark:text-white">Overview</h1>
                        <p className="text-xs text-slate-600 dark:text-slate-400">
                            {workspace?.name ?? 'Workspace'} at a glance · {currency}
                            {workspace?.closed_through ? ` · Closed through ${workspace.closed_through}` : ''}
                        </p>
                    </div>
                    <div className="flex flex-wrap items-center gap-2">
                        <Link
                            href={workspacePath(slug, '/financials')}
                            className="inline-flex items-center gap-1.5 rounded-xl border border-slate-200 bg-white/90 px-3.5 py-2 text-xs font-semibold text-slate-700 shadow-xs hover:bg-white dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
                        >
                            <FileSpreadsheet className="h-3.5 w-3.5 text-[var(--color-app-header-teal)]" />
                            Financial Reports
                        </Link>
                        {allowDraft && (
                            <Link
                                href={workspacePath(slug, '/transactions/new')}
                                className="inline-flex items-center gap-1.5 rounded-xl bg-[var(--color-app-header-teal)] px-4 py-2 text-xs font-semibold text-white shadow-sm hover:bg-[#248f82]"
                            >
                                <Plus className="h-3.5 w-3.5" />
                                New Transaction
                            </Link>
                        )}
                    </div>
                </div>

                {/* 4 Core v1 Accounting KPI Cards */}
                <div className="mb-6 grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-4">
                    <div className="rounded-2xl border border-slate-200 bg-white/95 p-5 shadow-xs dark:border-slate-700 dark:bg-slate-800/80">
                        <div className="flex items-center justify-between text-xs font-medium text-slate-500 dark:text-slate-400">
                            <span>Cash on Hand</span>
                            <Wallet className="h-4 w-4 text-[var(--color-app-header-teal)]" />
                        </div>
                        <div className="tabular-figures mt-2 font-mono text-2xl font-bold text-slate-900 dark:text-white">
                            {formatMoney(summary.cash_on_hand, currency)}
                        </div>
                        <p className="mt-1 text-xs text-slate-500 dark:text-slate-400">
                            All active bank &amp; cash accounts
                        </p>
                    </div>

                    <Link
                        href={workspacePath(slug, '/financials?tab=profit-loss')}
                        className="block rounded-2xl border border-slate-200 bg-white/95 p-5 shadow-xs transition-shadow hover:shadow-md dark:border-slate-700 dark:bg-slate-800/80"
                    >
                        <div className="flex items-center justify-between text-xs font-medium text-slate-500 dark:text-slate-400">
                            <span>Net Income (MTD)</span>
                            <FileSpreadsheet className="h-4 w-4 text-emerald-500" />
                        </div>
                        <div className={`tabular-figures mt-2 font-mono text-2xl font-bold ${netIncomeTone}`}>
                            {formatMoney(summary.mtd_net_income, currency)}
                        </div>
                        <p className="tabular-figures mt-1 font-mono text-xs text-slate-500 dark:text-slate-400">
                            {formatMoney(summary.mtd_revenue, currency)} rev ·{' '}
                            {formatMoney(summary.mtd_expenses, currency)} exp
                        </p>
                    </Link>

                    <Link
                        href={workspacePath(slug, '/transactions?status=draft')}
                        className="block rounded-2xl border border-slate-200 bg-white/95 p-5 shadow-xs transition-shadow hover:shadow-md dark:border-slate-700 dark:bg-slate-800/80"
                    >
                        <div className="flex items-center justify-between text-xs font-medium text-slate-500 dark:text-slate-400">
                            <span>Draft Journals</span>
                            <BookOpen className="h-4 w-4 text-amber-500" />
                        </div>
                        <div className="tabular-figures mt-2 text-2xl font-bold text-slate-900 dark:text-white">
                            {summary.draft_journal_count}
                        </div>
                        <p className="mt-1 text-xs text-slate-500 dark:text-slate-400">
                            {summary.draft_journal_count === 1 ? 'Entry awaiting review' : 'Entries awaiting review'}
                        </p>
                    </Link>

                    <Link
                        href={workspacePath(slug, '/reconciliations')}
                        className="block rounded-2xl border border-slate-200 bg-white/95 p-5 shadow-xs transition-shadow hover:shadow-md dark:border-slate-700 dark:bg-slate-800/80"
                    >
                        <div className="flex items-center justify-between text-xs font-medium text-slate-500 dark:text-slate-400">
                            <span>Reconciliations</span>
                            <Scale className="h-4 w-4 text-[var(--color-app-header-teal)]" />
                        </div>
                        <div className="tabular-figures mt-2 text-2xl font-bold text-slate-900 dark:text-white">
                            {summary.in_progress_reconciliations}
                        </div>
                        <p className="mt-1 text-xs text-slate-500 dark:text-slate-400">
                            {workspace?.closed_through
                                ? `Locked through ${workspace.closed_through}`
                                : 'In-progress statements'}
                        </p>
                    </Link>
                </div>

                {/* Recent Activity + Quick Accounting Links */}
                <div className="grid grid-cols-1 gap-6 lg:grid-cols-3">
                    <div className="overflow-hidden rounded-2xl border border-slate-200 bg-white/95 shadow-xs lg:col-span-2 dark:border-slate-700 dark:bg-slate-800/80">
                        <div className="flex items-center justify-between border-b border-slate-200 px-5 py-4 dark:border-slate-700">
                            <h2 className="text-sm font-bold text-slate-900 dark:text-white">Recent Transactions</h2>
                            <Link
                                href={workspacePath(slug, '/transactions')}
                                className="inline-flex items-center gap-1 text-xs font-semibold text-[var(--color-app-header-teal)] hover:underline"
                            >
                                View ledger
                                <ArrowRight className="h-3.5 w-3.5" />
                            </Link>
                        </div>

                        {summary.recent_transactions.length === 0 ? (
                            <div className="px-5 py-12 text-center text-sm text-slate-500 dark:text-slate-400">
                                No transactions recorded yet. Create your first journal entry or payment to get started.
                            </div>
                        ) : (
                            <ul className="divide-y divide-slate-100 dark:divide-slate-700/60">
                                {summary.recent_transactions.map((tx) => (
                                    <li key={tx.id}>
                                        <Link
                                            href={workspacePath(slug, `/transactions/${tx.id}`)}
                                            className="flex items-center justify-between gap-4 px-5 py-3.5 transition-colors hover:bg-slate-50/70 dark:hover:bg-slate-700/30"
                                        >
                                            <div className="min-w-0 flex-1">
                                                <div className="flex items-center gap-2">
                                                    <span className="truncate text-sm font-semibold text-slate-900 dark:text-white">
                                                        {tx.description || '—'}
                                                    </span>
                                                    <span
                                                        className={`inline-flex rounded-full px-2 py-0.5 text-[10px] font-semibold ${STATUS_BADGE_STYLES[tx.status]}`}
                                                    >
                                                        {STATUS_LABELS[tx.status]}
                                                    </span>
                                                </div>
                                                <div className="mt-0.5 flex items-center gap-2 font-mono text-xs text-slate-500 dark:text-slate-400">
                                                    <span>{tx.entry_date}</span>
                                                    <span>·</span>
                                                    <span>{tx.entry_number}</span>
                                                </div>
                                            </div>
                                            <div className="tabular-figures shrink-0 text-right font-mono">
                                                <div className="text-sm font-bold text-slate-900 dark:text-white">
                                                    {formatMoney(tx.amount, currency)}
                                                </div>
                                                {tx.currency_code &&
                                                    tx.currency_code.toUpperCase() !== currency.toUpperCase() &&
                                                    tx.foreign_amount && (
                                                        <div className="text-[11px] font-medium text-slate-500 dark:text-slate-400">
                                                            {formatMoney(tx.foreign_amount, tx.currency_code)}{' '}
                                                            {tx.currency_code.toUpperCase()}
                                                        </div>
                                                    )}
                                            </div>
                                        </Link>
                                    </li>
                                ))}
                            </ul>
                        )}
                    </div>

                    <div className="space-y-4">
                        <div className="rounded-2xl border border-slate-200 bg-white/95 p-5 shadow-xs dark:border-slate-700 dark:bg-slate-800/80">
                            <h2 className="mb-3 text-sm font-bold text-slate-900 dark:text-white">
                                Bookkeeper Shortcuts
                            </h2>
                            <div className="space-y-2">
                                <Link
                                    href={workspacePath(slug, '/accounts')}
                                    className="flex items-center justify-between rounded-xl border border-slate-200 px-3.5 py-2.5 text-xs font-semibold text-slate-700 transition-colors hover:bg-slate-50 dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-700/40"
                                >
                                    <span className="flex items-center gap-2">
                                        <Landmark className="h-4 w-4 text-[var(--color-app-header-teal)]" />
                                        Chart of Accounts &amp; BIR Tags
                                    </span>
                                    <ArrowRight className="h-3.5 w-3.5 text-slate-400" />
                                </Link>
                                <Link
                                    href={workspacePath(slug, '/reconciliations')}
                                    className="flex items-center justify-between rounded-xl border border-slate-200 px-3.5 py-2.5 text-xs font-semibold text-slate-700 transition-colors hover:bg-slate-50 dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-700/40"
                                >
                                    <span className="flex items-center gap-2">
                                        <Scale className="h-4 w-4 text-[var(--color-app-header-teal)]" />
                                        Monthly Bank Reconciliation
                                    </span>
                                    <ArrowRight className="h-3.5 w-3.5 text-slate-400" />
                                </Link>
                                <Link
                                    href={workspacePath(slug, '/financials?tab=trial-balance')}
                                    className="flex items-center justify-between rounded-xl border border-slate-200 px-3.5 py-2.5 text-xs font-semibold text-slate-700 transition-colors hover:bg-slate-50 dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-700/40"
                                >
                                    <span className="flex items-center gap-2">
                                        <FileSpreadsheet className="h-4 w-4 text-[var(--color-app-header-teal)]" />
                                        Trial Balance &amp; Balance Sheet
                                    </span>
                                    <ArrowRight className="h-3.5 w-3.5 text-slate-400" />
                                </Link>
                            </div>
                        </div>
                    </div>
                </div>
            </div>
        </AppLayout>
    );
}
