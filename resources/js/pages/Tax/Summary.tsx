import { Head, usePage } from '@inertiajs/react';
import { Copy, Download, FileJson, RefreshCw } from 'lucide-react';
import { useCallback, useEffect, useState } from 'react';
import { inputClass } from '@/components/transactions/constants';
import { todayInTimezone } from '@/components/transactions/helpers';
import { useToast } from '@/components/ui/Toast';
import { useWorkspaceRealtime } from '@/hooks/useWorkspaceRealtime';
import { AppLayout } from '@/layouts/AppLayout';
import { formatMoney } from '@/lib/money';
import { workspacePath, type SharedProps, type TaxSummaryReport } from '@/types/books';

interface TaxSummaryPageProps extends SharedProps {
    from?: string;
    to?: string;
    taxSummary?: TaxSummaryReport | null;
}

export default function TaxSummaryPage({
    from: initialFrom,
    to: initialTo,
    taxSummary: initialSummary = null,
}: TaxSummaryPageProps) {
    const { workspace } = usePage<SharedProps>().props;
    const { showToast } = useToast();

    const slug = workspace?.slug ?? 'default';
    const currency = initialSummary?.currency_code ?? workspace?.functional_currency ?? 'PHP';
    const defaultToday = todayInTimezone(workspace?.timezone);
    const defaultStart = `${defaultToday.slice(0, 7)}-01`;

    const [dateFrom, setDateFrom] = useState(initialFrom || defaultStart);
    const [dateTo, setDateTo] = useState(initialTo || defaultToday);
    const [summary, setSummary] = useState<TaxSummaryReport | null>(initialSummary);
    const [loading, setLoading] = useState(false);

    useEffect(() => {
        if (initialFrom) setDateFrom(initialFrom);
    }, [initialFrom]);

    useEffect(() => {
        if (initialTo) setDateTo(initialTo);
    }, [initialTo]);

    useEffect(() => {
        if (initialSummary) setSummary(initialSummary);
    }, [initialSummary]);

    useWorkspaceRealtime({
        events: ['journal.posted', 'journal.voided', 'journal.amended', 'period.closed', 'period.reopened'],
        isDirty: false,
    });

    const dateRangeInvalid = Boolean(dateFrom && dateTo && dateFrom > dateTo);
    const isStalePeriod = Boolean(summary && (summary.period_start !== dateFrom || summary.period_end !== dateTo));

    const fetchSummary = useCallback(
        async (from: string, to: string) => {
            if (!from || !to || from > to) return;
            setLoading(true);
            try {
                const url = `${workspacePath(slug, '/reports/tax-summary')}?from=${encodeURIComponent(from)}&to=${encodeURIComponent(to)}`;
                const res = await fetch(url, {
                    headers: { Accept: 'application/json' },
                    credentials: 'same-origin',
                });
                if (!res.ok) throw new Error(`HTTP ${res.status}`);
                const data = (await res.json()) as TaxSummaryReport;
                setSummary(data);
            } catch {
                showToast('Could not load tax summary for this period', { icon: 'error' });
            } finally {
                setLoading(false);
            }
        },
        [slug, showToast],
    );

    const handleDownloadJson = () => {
        if (!summary || isStalePeriod || dateRangeInvalid || typeof window === 'undefined') return;
        const blob = new Blob([JSON.stringify(summary, null, 2)], { type: 'application/json;charset=utf-8;' });
        const url = URL.createObjectURL(blob);
        const link = document.createElement('a');
        link.href = url;
        link.download = `${slug}-buwiz-forms-tax-summary-${summary.period_start}-to-${summary.period_end}.json`;
        document.body.appendChild(link);
        link.click();
        document.body.removeChild(link);
        URL.revokeObjectURL(url);
        showToast('Downloaded buwiz-forms JSON payload', { icon: 'success' });
    };

    const handleCopyApiUrl = async () => {
        if (typeof window === 'undefined' || !navigator.clipboard) return;
        const apiUrl = `${window.location.origin}/api/v1/workspaces/${slug}/tax-summary?from=${dateFrom}&to=${dateTo}`;
        try {
            await navigator.clipboard.writeText(apiUrl);
            showToast('Copied buwiz-forms API endpoint URL', { icon: 'success' });
        } catch {
            showToast('Could not copy API URL', { icon: 'error' });
        }
    };

    return (
        <AppLayout>
            <Head title="BIR Tax Summary & buwiz-forms Export" />

            <div className="mx-auto max-w-6xl px-4 py-6 sm:px-6 lg:px-8">
                {/* Header */}
                <div className="mb-5 flex flex-wrap items-center justify-between gap-4">
                    <div>
                        <h1 className="text-xl font-bold text-[#1e3a5f] dark:text-white">
                            BIR Tax Summary &amp; buwiz-forms Export
                        </h1>
                        <p className="text-xs text-slate-600 dark:text-slate-400">
                            {summary?.workspace_name ?? workspace?.name}
                            {summary?.tin ? ` · TIN ${summary.tin}` : ''} · Aligned to{' '}
                            <span className="font-mono">GET /api/v1/workspaces/{slug}/tax-summary</span>
                        </p>
                    </div>
                    <div className="flex flex-wrap items-center gap-2">
                        <div className="flex items-center gap-1.5 rounded-xl border border-slate-200 bg-white/90 px-3 py-1.5 shadow-xs dark:border-slate-700 dark:bg-slate-800">
                            <input
                                type="date"
                                aria-label="Tax period start date"
                                value={dateFrom}
                                max={dateTo || undefined}
                                onChange={(e) => setDateFrom(e.target.value)}
                                className={`${inputClass} !w-auto !border-0 !bg-transparent !px-1 !py-0.5 tabular-figures font-mono text-xs`}
                            />
                            <span className="text-xs text-slate-400">→</span>
                            <input
                                type="date"
                                aria-label="Tax period end date"
                                value={dateTo}
                                min={dateFrom || undefined}
                                onChange={(e) => setDateTo(e.target.value)}
                                className={`${inputClass} !w-auto !border-0 !bg-transparent !px-1 !py-0.5 tabular-figures font-mono text-xs`}
                            />
                        </div>
                        <button
                            type="button"
                            disabled={loading || dateRangeInvalid}
                            onClick={() => void fetchSummary(dateFrom, dateTo)}
                            className="inline-flex cursor-pointer items-center gap-1.5 rounded-xl border border-slate-200 bg-white/90 px-3.5 py-2 text-xs font-semibold text-slate-700 shadow-xs hover:bg-white disabled:opacity-50 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
                        >
                            <RefreshCw className={`h-3.5 w-3.5 ${loading ? 'animate-spin' : ''}`} />
                            {loading ? 'Loading…' : 'Refresh'}
                        </button>
                        <button
                            type="button"
                            onClick={() => void handleCopyApiUrl()}
                            className="inline-flex cursor-pointer items-center gap-1.5 rounded-xl border border-slate-200 bg-white/90 px-3.5 py-2 text-xs font-semibold text-slate-700 shadow-xs hover:bg-white dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
                        >
                            <Copy className="h-3.5 w-3.5" />
                            Copy API URL
                        </button>
                        <button
                            type="button"
                            disabled={!summary || isStalePeriod || dateRangeInvalid}
                            title={
                                isStalePeriod ? 'Refresh to load the selected date range before exporting' : undefined
                            }
                            onClick={handleDownloadJson}
                            className="inline-flex cursor-pointer items-center gap-1.5 rounded-xl bg-[var(--color-app-header-teal)] px-4 py-2 text-xs font-semibold text-white shadow-sm hover:bg-[#248f82] disabled:opacity-50"
                        >
                            <Download className="h-3.5 w-3.5" />
                            Export buwiz-forms JSON
                        </button>
                    </div>
                </div>

                {dateRangeInvalid && (
                    <div
                        role="alert"
                        className="mb-4 rounded-xl border border-amber-200 bg-amber-50 px-4 py-2.5 text-xs font-medium text-amber-800 dark:border-amber-800/60 dark:bg-amber-950/40 dark:text-amber-200"
                    >
                        Start date ({dateFrom}) cannot be after end date ({dateTo}).
                    </div>
                )}

                {!dateRangeInvalid && isStalePeriod && summary && (
                    <div
                        role="status"
                        className="mb-4 rounded-xl border border-amber-200 bg-amber-50 px-4 py-2.5 text-xs font-medium text-amber-800 dark:border-amber-800/60 dark:bg-amber-950/40 dark:text-amber-200"
                    >
                        Showing tax summary for {summary.period_start} → {summary.period_end}. Click Refresh to load{' '}
                        {dateFrom} → {dateTo} before exporting.
                    </div>
                )}

                {!summary ? (
                    <div className="rounded-2xl border border-slate-200 bg-white px-6 py-12 text-center dark:border-slate-700 dark:bg-slate-800/80">
                        <FileJson className="mx-auto mb-3 h-8 w-8 text-slate-400" />
                        <p className="text-sm font-medium text-slate-700 dark:text-slate-200">
                            Select a reporting period and click Refresh to compute the BIR tax summary.
                        </p>
                    </div>
                ) : (
                    <div className="space-y-6">
                        {/* 5 Core VAT + EWT KPI Tiles */}
                        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-5">
                            <div className="rounded-xl border border-slate-200 bg-white p-4 dark:border-slate-700 dark:bg-slate-800/80">
                                <div className="text-[11px] font-semibold tracking-wider text-slate-500 uppercase dark:text-slate-400">
                                    Output VAT
                                </div>
                                <div className="tabular-figures mt-1.5 font-mono text-lg font-bold text-slate-900 dark:text-white">
                                    {formatMoney(summary.output_vat_total, currency)}
                                </div>
                            </div>
                            <div className="rounded-xl border border-slate-200 bg-white p-4 dark:border-slate-700 dark:bg-slate-800/80">
                                <div className="text-[11px] font-semibold tracking-wider text-slate-500 uppercase dark:text-slate-400">
                                    Input VAT
                                </div>
                                <div className="tabular-figures mt-1.5 font-mono text-lg font-bold text-slate-900 dark:text-white">
                                    {formatMoney(summary.input_vat_total, currency)}
                                </div>
                            </div>
                            <div className="rounded-xl bg-[var(--color-app-header-teal)] p-4 text-white">
                                <div className="text-[11px] font-semibold tracking-wider text-white/80 uppercase">
                                    Net VAT Payable
                                </div>
                                <div className="tabular-figures mt-1.5 font-mono text-lg font-bold">
                                    {formatMoney(summary.net_vat_payable, currency)}
                                </div>
                            </div>
                            <div className="rounded-xl border border-slate-200 bg-white p-4 dark:border-slate-700 dark:bg-slate-800/80">
                                <div className="text-[11px] font-semibold tracking-wider text-slate-500 uppercase dark:text-slate-400">
                                    EWT Payable
                                </div>
                                <div className="tabular-figures mt-1.5 font-mono text-lg font-bold text-slate-900 dark:text-white">
                                    {formatMoney(summary.ewt_payable_total, currency)}
                                </div>
                            </div>
                            <div className="rounded-xl border border-slate-200 bg-white p-4 dark:border-slate-700 dark:bg-slate-800/80">
                                <div className="text-[11px] font-semibold tracking-wider text-slate-500 uppercase dark:text-slate-400">
                                    Creditable WHT (2307)
                                </div>
                                <div className="tabular-figures mt-1.5 font-mono text-lg font-bold text-emerald-700 dark:text-emerald-400">
                                    {formatMoney(summary.creditable_withholdings, currency)}
                                </div>
                            </div>
                        </div>

                        {/* Income Sources by BIR Category & VAT Classification */}
                        <div className="scroll-x-shadow overflow-x-auto rounded-xl border border-slate-200 bg-white dark:border-slate-700 dark:bg-slate-800/80">
                            <div className="border-b border-slate-200 bg-slate-50/80 px-5 py-3 text-xs font-bold tracking-wider text-slate-600 uppercase dark:border-slate-700 dark:bg-slate-800 dark:text-slate-300">
                                Income Sources by BIR Classification ({summary.period_start} → {summary.period_end})
                            </div>
                            <table className="w-full min-w-[600px] text-left text-sm">
                                <thead className="border-b border-slate-100 text-[11px] font-semibold tracking-wider text-slate-400 uppercase dark:border-slate-700/60">
                                    <tr>
                                        <th className="px-5 py-2.5">BIR Income Category</th>
                                        <th className="px-4 py-2.5">VAT Classification</th>
                                        <th className="px-4 py-2.5">ATC Code</th>
                                        <th className="px-5 py-2.5 text-right">Gross Amount</th>
                                    </tr>
                                </thead>
                                <tbody className="divide-y divide-slate-100 dark:divide-slate-700/60">
                                    {summary.income_sources.length === 0 ? (
                                        <tr>
                                            <td colSpan={4} className="px-5 py-6 text-center text-xs text-slate-400">
                                                No tagged revenue entries in this period.
                                            </td>
                                        </tr>
                                    ) : (
                                        summary.income_sources.map((src, idx) => (
                                            <tr key={`${src.bir_income_category}-${src.vat_classification}-${idx}`}>
                                                <td className="px-5 py-2.5 font-medium text-slate-900 dark:text-white">
                                                    {src.bir_income_category}
                                                </td>
                                                <td className="px-4 py-2.5 font-mono text-xs text-slate-600 dark:text-slate-300">
                                                    {src.vat_classification}
                                                    {src.is_vat_exempt ? ' (Exempt)' : ''}
                                                </td>
                                                <td className="px-4 py-2.5 font-mono text-xs text-slate-500 dark:text-slate-400">
                                                    {src.atc_code || '—'}
                                                </td>
                                                <td className="tabular-figures px-5 py-2.5 text-right font-mono font-semibold text-slate-900 dark:text-white">
                                                    {formatMoney(src.gross_amount, currency)}
                                                </td>
                                            </tr>
                                        ))
                                    )}
                                </tbody>
                            </table>
                        </div>

                        {/* Tax Code Aggregates & Control Account Deltas */}
                        <div className="grid grid-cols-1 gap-6 lg:grid-cols-2">
                            <div className="scroll-x-shadow overflow-x-auto rounded-xl border border-slate-200 bg-white dark:border-slate-700 dark:bg-slate-800/80">
                                <div className="border-b border-slate-200 bg-slate-50/80 px-5 py-3 text-xs font-bold tracking-wider text-slate-600 uppercase dark:border-slate-700 dark:bg-slate-800 dark:text-slate-300">
                                    Tax Code Aggregates (ATC / Withholding)
                                </div>
                                <table className="w-full text-left text-xs">
                                    <thead className="border-b border-slate-100 text-[11px] font-semibold tracking-wider text-slate-400 uppercase dark:border-slate-700/60">
                                        <tr>
                                            <th className="px-4 py-2">Code / ATC</th>
                                            <th className="px-3 py-2">Type</th>
                                            <th className="px-3 py-2">Party TIN</th>
                                            <th className="px-4 py-2 text-right">Net Tax</th>
                                        </tr>
                                    </thead>
                                    <tbody className="divide-y divide-slate-100 dark:divide-slate-700/60">
                                        {summary.tax_code_aggregates.length === 0 ? (
                                            <tr>
                                                <td colSpan={4} className="px-4 py-6 text-center text-slate-400">
                                                    No tax code postings in this period.
                                                </td>
                                            </tr>
                                        ) : (
                                            summary.tax_code_aggregates.map((tc, idx) => (
                                                <tr key={`${tc.tax_code_id}-${tc.party_tin ?? idx}`}>
                                                    <td className="px-4 py-2 font-mono font-semibold text-slate-900 dark:text-white">
                                                        {tc.code}
                                                        {tc.atc_code ? ` (${tc.atc_code})` : ''}
                                                    </td>
                                                    <td className="px-3 py-2 text-slate-600 uppercase dark:text-slate-300">
                                                        {tc.tax_type}
                                                    </td>
                                                    <td className="px-3 py-2 font-mono text-slate-500 dark:text-slate-400">
                                                        {tc.party_tin || '—'}
                                                    </td>
                                                    <td className="tabular-figures px-4 py-2 text-right font-mono font-semibold text-slate-900 dark:text-white">
                                                        {formatMoney(tc.net_tax_amount, currency)}
                                                    </td>
                                                </tr>
                                            ))
                                        )}
                                    </tbody>
                                </table>
                            </div>

                            <div className="scroll-x-shadow overflow-x-auto rounded-xl border border-slate-200 bg-white dark:border-slate-700 dark:bg-slate-800/80">
                                <div className="border-b border-slate-200 bg-slate-50/80 px-5 py-3 text-xs font-bold tracking-wider text-slate-600 uppercase dark:border-slate-700 dark:bg-slate-800 dark:text-slate-300">
                                    Tax Control Account Deltas
                                </div>
                                <table className="w-full text-left text-xs">
                                    <thead className="border-b border-slate-100 text-[11px] font-semibold tracking-wider text-slate-400 uppercase dark:border-slate-700/60">
                                        <tr>
                                            <th className="px-4 py-2">Account</th>
                                            <th className="px-3 py-2">Mapping Key</th>
                                            <th className="px-4 py-2 text-right">Period Delta</th>
                                        </tr>
                                    </thead>
                                    <tbody className="divide-y divide-slate-100 dark:divide-slate-700/60">
                                        {summary.control_account_deltas.length === 0 ? (
                                            <tr>
                                                <td colSpan={3} className="px-4 py-6 text-center text-slate-400">
                                                    No mapped tax control account movements.
                                                </td>
                                            </tr>
                                        ) : (
                                            summary.control_account_deltas.map((delta) => (
                                                <tr key={`${delta.account_id}-${delta.source_key}`}>
                                                    <td className="px-4 py-2 font-medium text-slate-900 dark:text-white">
                                                        <span className="mr-1.5 font-mono text-slate-400">
                                                            {delta.account_number}
                                                        </span>
                                                        {delta.account_name}
                                                    </td>
                                                    <td className="px-3 py-2 font-mono text-slate-500 dark:text-slate-400">
                                                        {delta.source_key}
                                                    </td>
                                                    <td className="tabular-figures px-4 py-2 text-right font-mono font-semibold text-slate-900 dark:text-white">
                                                        {formatMoney(delta.period_delta, currency)}
                                                    </td>
                                                </tr>
                                            ))
                                        )}
                                    </tbody>
                                </table>
                            </div>
                        </div>
                    </div>
                )}
            </div>
        </AppLayout>
    );
}
