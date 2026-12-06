import { Download, Loader2 } from 'lucide-react';
import { useState } from 'react';
import { Modal } from '@/components/ui/Modal';

export interface FinancialPackageOptions {
    include_transaction_list: boolean;
    include_trial_balance: boolean;
    include_profit_loss: boolean;
    include_balance_sheet: boolean;
    include_cash_flow: boolean;
}

interface FinancialPackageModalProps {
    open: boolean;
    onClose: () => void;
    onDownload: (options: FinancialPackageOptions) => void;
    loading: boolean;
    dateFrom: string;
    dateTo: string;
}

const REPORTS = [
    { key: 'include_transaction_list' as const, label: 'Transaction List', file: 'transaction-list.csv' },
    { key: 'include_trial_balance' as const, label: 'Trial Balance', file: 'trial-balance.csv' },
    { key: 'include_profit_loss' as const, label: 'Profit & Loss', file: 'profit-loss.csv' },
    { key: 'include_balance_sheet' as const, label: 'Balance Sheet', file: 'balance-sheet.csv' },
    { key: 'include_cash_flow' as const, label: 'Cash Flow Statement', file: 'cash-flow.csv' },
] as const;

type ReportKey = (typeof REPORTS)[number]['key'];

function formatDisplayDate(d: string): string {
    const dt = new Date(`${d}T00:00:00`);
    if (Number.isNaN(dt.getTime())) return d;
    return dt.toLocaleDateString('en-US', { month: 'short', day: 'numeric', year: 'numeric' });
}

export default function FinancialPackageModal({
    open,
    onClose,
    onDownload,
    loading,
    dateFrom,
    dateTo,
}: FinancialPackageModalProps) {
    const [selected, setSelected] = useState<FinancialPackageOptions>({
        include_transaction_list: true,
        include_trial_balance: true,
        include_profit_loss: true,
        include_balance_sheet: true,
        include_cash_flow: true,
    });

    const toggle = (key: ReportKey) => {
        setSelected((prev) => ({ ...prev, [key]: !prev[key] }));
    };

    const setAll = (val: boolean) => {
        setSelected({
            include_transaction_list: val,
            include_trial_balance: val,
            include_profit_loss: val,
            include_balance_sheet: val,
            include_cash_flow: val,
        });
    };

    const anySelected = Object.values(selected).some(Boolean);
    const allSelected = Object.values(selected).every(Boolean);
    const selectedCount = Object.values(selected).filter(Boolean).length;

    if (!open) return null;

    return (
        <Modal
            open={open}
            onClose={() => {
                if (!loading) onClose();
            }}
            title="Download Financial Package"
            description={`${formatDisplayDate(dateFrom)} — ${formatDisplayDate(dateTo)}`}
            size="sm"
            footer={
                <>
                    <button
                        type="button"
                        onClick={onClose}
                        disabled={loading}
                        data-testid="pkg-cancel-btn"
                        className="h-10 cursor-pointer rounded-lg bg-slate-100 px-4 text-sm font-medium text-slate-700 transition-colors hover:bg-slate-200 disabled:opacity-50 dark:bg-slate-800 dark:text-slate-300 dark:hover:bg-slate-700"
                    >
                        Cancel
                    </button>
                    <button
                        type="button"
                        onClick={() => onDownload(selected)}
                        disabled={!anySelected || loading}
                        data-testid="pkg-download-btn"
                        className="flex h-10 cursor-pointer items-center justify-center gap-2 rounded-lg bg-[var(--color-app-header-teal,#1a6b3c)] px-4 text-sm font-medium text-white transition-opacity hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-40"
                    >
                        {loading ? (
                            <>
                                <Loader2 className="h-4 w-4 animate-spin" />
                                Generating…
                            </>
                        ) : (
                            <>
                                <Download className="h-4 w-4" />
                                Download ZIP
                            </>
                        )}
                    </button>
                </>
            }
        >
            <div data-testid="financial-package-modal">
                <div className="-mx-4 flex items-center justify-between border-b border-slate-100 px-4 pb-2 dark:border-slate-700">
                    <span className="text-xs font-medium text-slate-500 dark:text-slate-400">
                        {selectedCount} of {REPORTS.length} reports selected
                    </span>
                    <button
                        type="button"
                        onClick={() => setAll(!allSelected)}
                        data-testid="pkg-toggle-all"
                        className="cursor-pointer text-xs font-medium text-[var(--color-app-header-teal,#1a6b3c)] hover:underline"
                    >
                        {allSelected ? 'Deselect All' : 'Select All'}
                    </button>
                </div>

                <div className="space-y-1 pt-2">
                    {REPORTS.map((report) => (
                        <label
                            key={report.key}
                            className="flex cursor-pointer items-center gap-3 rounded-lg px-3 py-2.5 transition-colors hover:bg-slate-50 dark:hover:bg-slate-800"
                        >
                            <input
                                type="checkbox"
                                checked={selected[report.key]}
                                onChange={() => toggle(report.key)}
                                data-testid={`pkg-report-${report.key}`}
                                className="h-4 w-4 shrink-0 cursor-pointer rounded border-slate-300 accent-[var(--color-app-header-teal,#1a6b3c)] dark:border-slate-600"
                            />
                            <div className="min-w-0 flex-1">
                                <div className="text-sm font-medium text-slate-800 dark:text-slate-200">
                                    {report.label}
                                </div>
                                <div className="text-[11px] text-slate-400 dark:text-slate-500">{report.file}</div>
                            </div>
                            <span className="rounded bg-slate-100 px-1.5 py-0.5 text-[11px] font-medium text-slate-500 dark:bg-slate-800 dark:text-slate-400">
                                CSV
                            </span>
                        </label>
                    ))}
                </div>
            </div>
        </Modal>
    );
}
