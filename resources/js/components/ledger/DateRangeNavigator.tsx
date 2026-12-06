import {
    ChevronDown,
    Download,
    FileSpreadsheet,
    FolderArchive,
    Lock,
    MoreVertical,
    Pencil,
    Plus,
    Upload,
} from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { SmartDateFilter } from '@/components/smart-date-filter/SmartDateFilter';
import type { DateRangeValue } from '@/components/smart-date-filter/types';

interface DateRangeNavigatorProps {
    dateFrom: string;
    dateTo: string;
    onDateChange: (from: string, to: string) => void;
    onAddTransaction?: () => void;
    canCreate?: boolean;
    onManageClose?: () => void;
    canManageClose?: boolean;
    closedDate?: string | null;
    onImportBankTransactions?: () => void;
    onImportJournalEntries?: () => void;
    onDownloadCSV?: () => void;
    onDownloadFinancialPackage?: () => void;
    exportLoading?: 'csv' | 'package' | null;
}

type PeriodGranularity = 'month' | 'quarter' | 'year';

interface PeriodTab {
    id: string;
    label: string;
    from: string;
    to: string;
    isClosed: boolean;
}

const MONTH_LABELS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

function pad2(n: number): string {
    return String(n).padStart(2, '0');
}

function lastDayOfMonth(year: number, monthIndex0: number): number {
    return new Date(year, monthIndex0 + 1, 0).getDate();
}

function buildPeriodTabs(granularity: PeriodGranularity, anchorYear: number, closedDate: string | null): PeriodTab[] {
    if (granularity === 'month') {
        return MONTH_LABELS.map((m, idx) => {
            const from = `${anchorYear}-${pad2(idx + 1)}-01`;
            const to = `${anchorYear}-${pad2(idx + 1)}-${pad2(lastDayOfMonth(anchorYear, idx))}`;
            return {
                id: `${anchorYear}-${pad2(idx + 1)}`,
                label: m,
                from,
                to,
                isClosed: Boolean(closedDate && to <= closedDate),
            };
        });
    }
    if (granularity === 'quarter') {
        return [0, 1, 2, 3].map((q) => {
            const startM = q * 3;
            const endM = startM + 2;
            const from = `${anchorYear}-${pad2(startM + 1)}-01`;
            const to = `${anchorYear}-${pad2(endM + 1)}-${pad2(lastDayOfMonth(anchorYear, endM))}`;
            return {
                id: `${anchorYear}-Q${q + 1}`,
                label: `Q${q + 1} ${anchorYear}`,
                from,
                to,
                isClosed: Boolean(closedDate && to <= closedDate),
            };
        });
    }
    const years = [anchorYear - 2, anchorYear - 1, anchorYear, anchorYear + 1];
    return years.map((y) => {
        const from = `${y}-01-01`;
        const to = `${y}-12-31`;
        return {
            id: `${y}`,
            label: `${y}`,
            from,
            to,
            isClosed: Boolean(closedDate && to <= closedDate),
        };
    });
}

export default function DateRangeNavigator({
    dateFrom,
    dateTo,
    onDateChange,
    onAddTransaction,
    canCreate = true,
    onManageClose,
    canManageClose = false,
    closedDate = null,
    onImportBankTransactions,
    onImportJournalEntries,
    onDownloadCSV,
    onDownloadFinancialPackage,
    exportLoading = null,
}: DateRangeNavigatorProps) {
    const [granularity, setGranularity] = useState<PeriodGranularity>('month');
    const [splitMenuOpen, setSplitMenuOpen] = useState(false);
    const [moreMenuOpen, setMoreMenuOpen] = useState(false);
    const splitRef = useRef<HTMLDivElement>(null);
    const moreRef = useRef<HTMLDivElement>(null);

    const anchorYear = useMemo(() => {
        const parsed = Number((dateFrom || '').slice(0, 4));
        return Number.isFinite(parsed) && parsed > 1990 ? parsed : new Date().getFullYear();
    }, [dateFrom]);

    const tabs = useMemo(
        () => buildPeriodTabs(granularity, anchorYear, closedDate),
        [granularity, anchorYear, closedDate],
    );

    useEffect(() => {
        const onDocClick = (e: MouseEvent) => {
            if (splitRef.current && !splitRef.current.contains(e.target as Node)) {
                setSplitMenuOpen(false);
            }
            if (moreRef.current && !moreRef.current.contains(e.target as Node)) {
                setMoreMenuOpen(false);
            }
        };
        document.addEventListener('mousedown', onDocClick);
        return () => document.removeEventListener('mousedown', onDocClick);
    }, []);

    const dateRangeValue: DateRangeValue = useMemo(() => ({ from: dateFrom, to: dateTo }), [dateFrom, dateTo]);

    return (
        <div
            data-testid="date-range-navigator"
            className="flex flex-wrap items-center gap-2 border-b border-emerald-700/20 bg-gradient-to-r from-[#165e34] to-[#229954] px-4 py-2 text-white sm:px-5 dark:from-[#104926] dark:to-[#18763e]"
        >
            {/* Left: Prev/Next + SmartDateFilter */}
            <div className="flex shrink-0 items-center">
                <SmartDateFilter
                    value={dateRangeValue}
                    onChange={(next) => onDateChange(next.from, next.to)}
                    variant="header"
                    showSteppers
                />
            </div>

            {/* Granularity pill */}
            <div className="hidden shrink-0 items-center rounded-md bg-white/10 p-0.5 text-[11px] sm:flex">
                {(['month', 'quarter', 'year'] as const).map((g) => (
                    <button
                        key={g}
                        type="button"
                        onClick={() => setGranularity(g)}
                        className={`cursor-pointer rounded px-2 py-0.5 font-medium capitalize transition-colors ${
                            granularity === g ? 'bg-white/20 text-white' : 'text-white/65 hover:text-white'
                        }`}
                    >
                        {g === 'month' ? 'M' : g === 'quarter' ? 'Q' : 'Y'}
                    </button>
                ))}
            </div>

            {/* Scrollable Period Tabs with close lock/pencil indicators */}
            <div className="no-scrollbar flex min-w-0 flex-1 items-center gap-1 overflow-x-auto py-0.5">
                {tabs.map((tab) => {
                    const isActive = dateFrom === tab.from && dateTo === tab.to;
                    return (
                        <button
                            key={tab.id}
                            type="button"
                            onClick={() => onDateChange(tab.from, tab.to)}
                            data-testid={`period-tab-${tab.id}`}
                            title={tab.isClosed ? `${tab.label} (Closed)` : `${tab.label} (Open)`}
                            className={`flex shrink-0 cursor-pointer items-center gap-1 rounded-md px-2 py-1 text-[11px] font-medium whitespace-nowrap transition-colors ${
                                isActive
                                    ? 'bg-white text-emerald-800 shadow-2xs'
                                    : 'text-white/80 hover:bg-white/10 hover:text-white'
                            }`}
                        >
                            <span>{tab.label}</span>
                            {tab.isClosed ? (
                                <Lock className="h-2.5 w-2.5 opacity-75" />
                            ) : (
                                <Pencil className="h-2.5 w-2.5 opacity-50" />
                            )}
                        </button>
                    );
                })}
            </div>

            {/* Right controls: Manage Close, Add Transaction split button, More menu */}
            <div className="flex shrink-0 items-center gap-1.5">
                {canManageClose && onManageClose && (
                    <button
                        type="button"
                        onClick={onManageClose}
                        data-testid="manage-close-btn"
                        className="hidden cursor-pointer items-center gap-1.5 rounded-lg border border-white/20 bg-white/10 px-2.5 py-1.5 text-xs font-medium text-white transition-colors hover:bg-white/20 md:inline-flex"
                    >
                        <Lock className="h-3 w-3" />
                        <span>{closedDate ? `Closed ${closedDate}` : 'Manage Close'}</span>
                    </button>
                )}

                {canCreate && onAddTransaction && (
                    <div ref={splitRef} className="relative inline-flex rounded-lg bg-white/15 shadow-2xs">
                        <button
                            type="button"
                            onClick={onAddTransaction}
                            data-testid="add-transaction-btn"
                            className="flex cursor-pointer items-center gap-1.5 rounded-l-lg px-2.5 py-1.5 text-xs font-medium whitespace-nowrap text-white transition-colors hover:bg-white/10 sm:px-3"
                        >
                            <Plus className="h-3.5 w-3.5" />
                            <span className="hidden sm:inline">Add Transaction</span>
                        </button>
                        {(onImportBankTransactions || onImportJournalEntries) && (
                            <button
                                type="button"
                                onClick={() => setSplitMenuOpen((v) => !v)}
                                aria-label="Import options"
                                data-testid="add-transaction-split-btn"
                                className="flex w-7 cursor-pointer items-center justify-center rounded-r-lg border-l border-white/20 text-white transition-colors hover:bg-white/10"
                            >
                                <ChevronDown className="h-3 w-3" />
                            </button>
                        )}
                        {splitMenuOpen && (
                            <div className="absolute top-full right-0 z-50 mt-1 w-56 rounded-lg border border-slate-200 bg-white py-1 text-slate-700 shadow-lg dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200">
                                {onImportBankTransactions && (
                                    <button
                                        type="button"
                                        onClick={() => {
                                            setSplitMenuOpen(false);
                                            onImportBankTransactions();
                                        }}
                                        data-testid="import-bank-btn"
                                        className="flex w-full cursor-pointer items-center gap-2 px-3 py-2 text-left text-xs hover:bg-slate-50 dark:hover:bg-slate-800"
                                    >
                                        <Upload className="h-3.5 w-3.5 text-slate-400" />
                                        Import Bank Transactions…
                                    </button>
                                )}
                                {onImportJournalEntries && (
                                    <button
                                        type="button"
                                        onClick={() => {
                                            setSplitMenuOpen(false);
                                            onImportJournalEntries();
                                        }}
                                        data-testid="import-journal-btn"
                                        className="flex w-full cursor-pointer items-center gap-2 px-3 py-2 text-left text-xs hover:bg-slate-50 dark:hover:bg-slate-800"
                                    >
                                        <FileSpreadsheet className="h-3.5 w-3.5 text-slate-400" />
                                        Import Journal Entries…
                                    </button>
                                )}
                            </div>
                        )}
                    </div>
                )}

                {(onDownloadCSV || onDownloadFinancialPackage) && (
                    <div ref={moreRef} className="relative">
                        <button
                            type="button"
                            onClick={() => setMoreMenuOpen((v) => !v)}
                            data-testid="ledger-more-menu"
                            aria-label="Export options"
                            className="flex h-8 w-8 cursor-pointer items-center justify-center rounded-full text-white/75 transition-colors hover:bg-white/10 hover:text-white"
                        >
                            <MoreVertical className="h-4 w-4" />
                        </button>
                        {moreMenuOpen && (
                            <div className="absolute top-full right-0 z-50 mt-1 w-56 rounded-lg border border-slate-200 bg-white py-1 text-slate-700 shadow-lg dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200">
                                {onDownloadCSV && (
                                    <button
                                        type="button"
                                        disabled={exportLoading === 'csv'}
                                        onClick={() => {
                                            setMoreMenuOpen(false);
                                            onDownloadCSV();
                                        }}
                                        data-testid="download-csv-btn"
                                        className="flex w-full cursor-pointer items-center gap-2 px-3 py-2 text-left text-xs hover:bg-slate-50 disabled:opacity-50 dark:hover:bg-slate-800"
                                    >
                                        <Download className="h-3.5 w-3.5 text-slate-400" />
                                        {exportLoading === 'csv' ? 'Downloading…' : 'Download CSV'}
                                    </button>
                                )}
                                {onDownloadFinancialPackage && (
                                    <button
                                        type="button"
                                        disabled={exportLoading === 'package'}
                                        onClick={() => {
                                            setMoreMenuOpen(false);
                                            onDownloadFinancialPackage();
                                        }}
                                        data-testid="download-financial-pkg-btn"
                                        className="flex w-full cursor-pointer items-center gap-2 px-3 py-2 text-left text-xs hover:bg-slate-50 disabled:opacity-50 dark:hover:bg-slate-800"
                                    >
                                        <FolderArchive className="h-3.5 w-3.5 text-slate-400" />
                                        Download Financial Package…
                                    </button>
                                )}
                            </div>
                        )}
                    </div>
                )}
            </div>
        </div>
    );
}
