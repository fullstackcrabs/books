import { Head, router, usePage } from '@inertiajs/react';
import { Download, Printer } from 'lucide-react';
import { useEffect, useState } from 'react';
import { buildReportCsv, downloadCsv } from '@/components/financials/csvExport';
import {
    BalanceSheetView,
    CashFlowView,
    GeneralLedgerView,
    ProfitLossView,
    TrialBalanceView,
} from '@/components/financials/ReportTables';
import { inputClass } from '@/components/transactions/constants';
import { todayInTimezone } from '@/components/transactions/helpers';
import { useWorkspaceRealtime } from '@/hooks/useWorkspaceRealtime';
import { AppLayout } from '@/layouts/AppLayout';
import {
    workspacePath,
    type BalanceSheetReport,
    type CashFlowReport,
    type FinancialReportTab,
    type GeneralLedgerReport,
    type ProfitLossReport,
    type SharedProps,
    type TrialBalanceReport,
} from '@/types/books';

interface FinancialsPageProps extends SharedProps {
    activeTab?: FinancialReportTab;
    from?: string;
    to?: string;
    trialBalance?: TrialBalanceReport;
    profitLoss?: ProfitLossReport;
    balanceSheet?: BalanceSheetReport;
    generalLedger?: GeneralLedgerReport;
    cashFlow?: CashFlowReport;
}

const REPORT_TABS: Array<{ id: FinancialReportTab; label: string }> = [
    { id: 'trial-balance', label: 'Trial Balance' },
    { id: 'profit-loss', label: 'Profit & Loss' },
    { id: 'balance-sheet', label: 'Balance Sheet' },
    { id: 'general-ledger', label: 'General Ledger' },
    { id: 'cash-flow', label: 'Cash Flow' },
];

export default function FinancialsIndex({
    activeTab: initialTab = 'profit-loss',
    from: initialFrom,
    to: initialTo,
    trialBalance,
    profitLoss,
    balanceSheet,
    generalLedger,
    cashFlow,
}: FinancialsPageProps) {
    const { workspace } = usePage<SharedProps>().props;
    const slug = workspace?.slug ?? 'default';
    const currency = workspace?.functional_currency ?? 'PHP';

    const defaultToday = todayInTimezone(workspace?.timezone);
    const defaultStart = `${defaultToday.slice(0, 7)}-01`;

    const [activeTab, setActiveTab] = useState<FinancialReportTab>(initialTab);
    const [dateFrom, setDateFrom] = useState(initialFrom || defaultStart);
    const [dateTo, setDateTo] = useState(initialTo || defaultToday);

    useEffect(() => {
        setActiveTab(initialTab);
    }, [initialTab]);

    useEffect(() => {
        if (initialFrom) setDateFrom(initialFrom);
    }, [initialFrom]);

    useEffect(() => {
        if (initialTo) setDateTo(initialTo);
    }, [initialTo]);

    const dateRangeInvalid = Boolean(dateFrom && dateTo && dateFrom > dateTo);

    useWorkspaceRealtime({
        events: ['journal.posted', 'journal.voided', 'journal.amended', 'period.closed', 'period.reopened'],
        isDirty: false,
    });

    const navigateReport = (nextTab: FinancialReportTab, nextFrom: string, nextTo: string) => {
        setActiveTab(nextTab);
        if (nextFrom && nextTo && nextFrom > nextTo) return;
        router.get(
            workspacePath(slug, '/financials'),
            { tab: nextTab, from: nextFrom, to: nextTo },
            { preserveState: true, preserveScroll: true, replace: true },
        );
    };

    const handleExportCsv = () => {
        const csv = buildReportCsv({
            tab: activeTab,
            trialBalance,
            profitLoss,
            balanceSheet,
            generalLedger,
            cashFlow,
        });
        if (!csv) return;
        downloadCsv(`${slug}-${activeTab}-${dateFrom}-to-${dateTo}.csv`, csv);
    };

    return (
        <AppLayout>
            <Head title="Financial Reports" />

            <div className="mx-auto max-w-6xl px-4 py-6 sm:px-6 lg:px-8">
                {/* Header */}
                <div className="mb-5 flex flex-wrap items-center justify-between gap-4">
                    <div>
                        <h1 className="text-xl font-bold text-[#1e3a5f] dark:text-white">Financial Reports</h1>
                        <p className="text-xs text-slate-600 dark:text-slate-400">
                            {workspace?.name} · Functional currency {currency}
                            {workspace?.closed_through ? ` · Books closed through ${workspace.closed_through}` : ''}
                        </p>
                    </div>
                    <div className="flex flex-wrap items-center gap-2 print:hidden">
                        <div className="flex items-center gap-1.5 rounded-xl border border-slate-200 bg-white/90 px-3 py-1.5 shadow-xs dark:border-slate-700 dark:bg-slate-800">
                            <input
                                type="date"
                                aria-label="Report start date"
                                value={dateFrom}
                                max={dateTo || undefined}
                                onChange={(e) => {
                                    const nextFrom = e.target.value;
                                    setDateFrom(nextFrom);
                                    navigateReport(activeTab, nextFrom, dateTo);
                                }}
                                className={`${inputClass} !w-auto !border-0 !bg-transparent !px-1 !py-0.5 tabular-figures font-mono text-xs`}
                            />
                            <span className="text-xs text-slate-400">→</span>
                            <input
                                type="date"
                                aria-label="Report end date"
                                value={dateTo}
                                min={dateFrom || undefined}
                                onChange={(e) => {
                                    const nextTo = e.target.value;
                                    setDateTo(nextTo);
                                    navigateReport(activeTab, dateFrom, nextTo);
                                }}
                                className={`${inputClass} !w-auto !border-0 !bg-transparent !px-1 !py-0.5 tabular-figures font-mono text-xs`}
                            />
                        </div>
                        <button
                            type="button"
                            onClick={handleExportCsv}
                            className="inline-flex cursor-pointer items-center gap-1.5 rounded-xl border border-slate-200 bg-white/90 px-3.5 py-2 text-xs font-semibold text-slate-700 shadow-xs hover:bg-white dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
                        >
                            <Download className="h-3.5 w-3.5" />
                            Export CSV
                        </button>
                        <button
                            type="button"
                            onClick={() => typeof window !== 'undefined' && window.print()}
                            className="inline-flex cursor-pointer items-center gap-1.5 rounded-xl bg-[var(--color-app-header-teal)] px-3.5 py-2 text-xs font-semibold text-white shadow-sm hover:bg-[#248f82]"
                        >
                            <Printer className="h-3.5 w-3.5" />
                            Print
                        </button>
                    </div>
                </div>

                {dateRangeInvalid && (
                    <div
                        role="alert"
                        className="mb-4 rounded-xl border border-amber-200 bg-amber-50 px-4 py-2.5 text-xs font-medium text-amber-800 dark:border-amber-800/60 dark:bg-amber-950/40 dark:text-amber-200"
                    >
                        Start date ({dateFrom}) cannot be after end date ({dateTo}). Adjust the period to reload.
                    </div>
                )}

                {/* 5 Canonical Report Tabs */}
                <nav
                    aria-label="Financial report tabs"
                    className="mb-5 flex gap-1 overflow-x-auto rounded-xl border border-slate-200 bg-white/90 p-1 shadow-xs dark:border-slate-700 dark:bg-slate-800/80 print:hidden"
                >
                    {REPORT_TABS.map((tab) => {
                        const active = activeTab === tab.id;
                        return (
                            <button
                                key={tab.id}
                                type="button"
                                onClick={() => navigateReport(tab.id, dateFrom, dateTo)}
                                className={`cursor-pointer rounded-lg px-4 py-2 text-xs font-semibold whitespace-nowrap transition-colors ${
                                    active
                                        ? 'bg-[var(--color-app-header-teal)] text-white shadow-xs'
                                        : 'text-slate-600 hover:bg-slate-100 hover:text-slate-900 dark:text-slate-300 dark:hover:bg-slate-700/60'
                                }`}
                            >
                                {tab.label}
                            </button>
                        );
                    })}
                </nav>

                {/* Active Report Body */}
                {activeTab === 'trial-balance' && trialBalance && (
                    <TrialBalanceView report={trialBalance} currency={currency} />
                )}
                {activeTab === 'profit-loss' && profitLoss && (
                    <ProfitLossView report={profitLoss} currency={currency} />
                )}
                {activeTab === 'balance-sheet' && balanceSheet && (
                    <BalanceSheetView report={balanceSheet} currency={currency} />
                )}
                {activeTab === 'general-ledger' && generalLedger && (
                    <GeneralLedgerView report={generalLedger} currency={currency} slug={slug} />
                )}
                {activeTab === 'cash-flow' && cashFlow && <CashFlowView report={cashFlow} currency={currency} />}

                {((activeTab === 'trial-balance' && !trialBalance) ||
                    (activeTab === 'profit-loss' && !profitLoss) ||
                    (activeTab === 'balance-sheet' && !balanceSheet) ||
                    (activeTab === 'general-ledger' && !generalLedger) ||
                    (activeTab === 'cash-flow' && !cashFlow)) && (
                    <div className="rounded-xl border border-slate-200 bg-white px-6 py-12 text-center text-sm text-slate-500 dark:border-slate-700 dark:bg-slate-800/80 dark:text-slate-400">
                        No report data returned for this period. Adjust the date range or post transactions to populate
                        this statement.
                    </div>
                )}
            </div>
        </AppLayout>
    );
}
