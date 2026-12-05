import { Link } from '@inertiajs/react';
import { AlertTriangle, CheckCircle2 } from 'lucide-react';
import { safeMoneyToMinorUnits } from '@/components/transactions/helpers';
import { formatMoney, getCurrencyMeta } from '@/lib/money';
import {
    workspacePath,
    type BalanceSheetReport,
    type CashFlowReport,
    type GeneralLedgerReport,
    type ProfitLossReport,
    type ReportAccountLine,
    type TrialBalanceReport,
} from '@/types/books';

function MoneyCell({
    amount,
    currency,
    emphasis = false,
    colored = false,
}: {
    amount: string;
    currency: string;
    emphasis?: boolean;
    colored?: boolean;
}) {
    const minor = getCurrencyMeta(currency).minorUnits;
    const val = safeMoneyToMinorUnits(amount, minor);
    const colorClass = colored
        ? val > 0n
            ? 'text-emerald-700 dark:text-emerald-400'
            : val < 0n
              ? 'text-red-600 dark:text-red-400'
              : 'text-slate-600 dark:text-slate-300'
        : emphasis
          ? 'text-slate-900 dark:text-white'
          : 'text-slate-700 dark:text-slate-200';

    return (
        <span className={`tabular-figures font-mono ${emphasis ? 'font-bold' : 'font-medium'} ${colorClass}`}>
            {formatMoney(amount, currency)}
        </span>
    );
}

function StatementSection({
    title,
    rows,
    totalLabel,
    totalAmount,
    currency,
}: {
    title: string;
    rows: ReportAccountLine[];
    totalLabel: string;
    totalAmount: string;
    currency: string;
}) {
    return (
        <div className="overflow-hidden rounded-xl border border-slate-200 bg-white dark:border-slate-700 dark:bg-slate-800/80">
            <div className="border-b border-slate-100 bg-slate-50/80 px-5 py-2.5 text-xs font-bold tracking-wider text-slate-600 uppercase dark:border-slate-700 dark:bg-slate-800 dark:text-slate-300">
                {title}
            </div>
            <div className="divide-y divide-slate-100 dark:divide-slate-700/60">
                {rows.length === 0 ? (
                    <div className="px-5 py-4 text-xs text-slate-400">No activity in this section.</div>
                ) : (
                    rows.map((row) => (
                        <div key={row.account_id} className="flex items-center justify-between px-5 py-2.5 text-sm">
                            <div className="flex items-center gap-2.5">
                                <span className="font-mono text-xs text-slate-400">{row.code}</span>
                                <span className="text-slate-800 dark:text-slate-100">{row.name}</span>
                            </div>
                            <MoneyCell amount={row.amount} currency={currency} />
                        </div>
                    ))
                )}
            </div>
            <div className="flex items-center justify-between border-t border-slate-200 bg-slate-50/60 px-5 py-3 text-sm font-bold dark:border-slate-700 dark:bg-slate-900/40">
                <span className="text-slate-800 dark:text-slate-100">{totalLabel}</span>
                <MoneyCell amount={totalAmount} currency={currency} emphasis />
            </div>
        </div>
    );
}

export function TrialBalanceView({ report, currency }: { report: TrialBalanceReport; currency: string }) {
    const minor = getCurrencyMeta(currency).minorUnits;
    const totalDr = safeMoneyToMinorUnits(report.total_debit, minor);
    const totalCr = safeMoneyToMinorUnits(report.total_credit, minor);
    const balanced = totalDr === totalCr;

    return (
        <div className="space-y-4">
            <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-slate-200 bg-white px-5 py-3 dark:border-slate-700 dark:bg-slate-800/80">
                <div className="text-xs text-slate-600 dark:text-slate-300">
                    Trial Balance as of <span className="font-mono font-semibold">{report.as_of}</span> ·{' '}
                    {report.rows.length} accounts
                </div>
                <span
                    className={`inline-flex items-center gap-1.5 rounded-full px-3 py-1 text-xs font-semibold ${
                        balanced
                            ? 'bg-emerald-50 text-emerald-700 dark:bg-emerald-900/40 dark:text-emerald-300'
                            : 'bg-red-50 text-red-700 dark:bg-red-900/40 dark:text-red-300'
                    }`}
                >
                    {balanced ? <CheckCircle2 className="h-3.5 w-3.5" /> : <AlertTriangle className="h-3.5 w-3.5" />}
                    {balanced ? 'Debits equal Credits' : 'Out of Balance'}
                </span>
            </div>

            <div className="scroll-x-shadow overflow-x-auto rounded-xl border border-slate-200 bg-white dark:border-slate-700 dark:bg-slate-800/80">
                <table className="w-full min-w-[680px] text-left text-sm">
                    <thead className="border-b border-slate-200 bg-slate-50/80 text-[11px] font-semibold tracking-wider text-slate-500 uppercase dark:border-slate-700 dark:bg-slate-800 dark:text-slate-400">
                        <tr>
                            <th className="px-5 py-3">Code</th>
                            <th className="px-4 py-3">Account</th>
                            <th className="px-4 py-3">Type</th>
                            <th className="px-4 py-3 text-right">Debit</th>
                            <th className="px-4 py-3 text-right">Credit</th>
                            <th className="px-5 py-3 text-right">Net Balance</th>
                        </tr>
                    </thead>
                    <tbody className="divide-y divide-slate-100 dark:divide-slate-700/60">
                        {report.rows.map((row) => (
                            <tr key={row.account_id} className="hover:bg-slate-50/60 dark:hover:bg-slate-700/30">
                                <td className="px-5 py-2.5 font-mono text-xs text-slate-500 dark:text-slate-400">
                                    {row.code}
                                </td>
                                <td className="px-4 py-2.5 font-medium text-slate-800 dark:text-slate-100">
                                    {row.name}
                                </td>
                                <td className="px-4 py-2.5 text-xs text-slate-500 capitalize dark:text-slate-400">
                                    {row.account_type}
                                </td>
                                <td className="px-4 py-2.5 text-right">
                                    <MoneyCell amount={row.debit} currency={currency} />
                                </td>
                                <td className="px-4 py-2.5 text-right">
                                    <MoneyCell amount={row.credit} currency={currency} />
                                </td>
                                <td className="px-5 py-2.5 text-right">
                                    <MoneyCell amount={row.net_balance} currency={currency} />
                                </td>
                            </tr>
                        ))}
                    </tbody>
                    <tfoot className="border-t-2 border-slate-200 bg-slate-50 font-bold dark:border-slate-700 dark:bg-slate-900/50">
                        <tr>
                            <td colSpan={3} className="px-5 py-3 text-sm text-slate-900 dark:text-white">
                                Total
                            </td>
                            <td className="px-4 py-3 text-right">
                                <MoneyCell amount={report.total_debit} currency={currency} emphasis />
                            </td>
                            <td className="px-4 py-3 text-right">
                                <MoneyCell amount={report.total_credit} currency={currency} emphasis />
                            </td>
                            <td className="px-5 py-3 text-right text-xs text-slate-400">—</td>
                        </tr>
                    </tfoot>
                </table>
            </div>
        </div>
    );
}

export function ProfitLossView({ report, currency }: { report: ProfitLossReport; currency: string }) {
    return (
        <div className="space-y-4">
            <StatementSection
                title="Revenue"
                rows={report.revenue}
                totalLabel="Total Revenue"
                totalAmount={report.total_revenue}
                currency={currency}
            />

            {report.cost_of_goods_sold.length > 0 && (
                <StatementSection
                    title="Cost of Goods Sold"
                    rows={report.cost_of_goods_sold}
                    totalLabel="Total COGS"
                    totalAmount={report.total_cogs}
                    currency={currency}
                />
            )}

            <div className="flex items-center justify-between rounded-xl border border-slate-200 bg-slate-50 px-5 py-3 text-sm font-bold dark:border-slate-700 dark:bg-slate-800/80">
                <span className="text-slate-800 dark:text-slate-100">Gross Profit</span>
                <MoneyCell amount={report.gross_profit} currency={currency} emphasis />
            </div>

            <StatementSection
                title="Operating Expenses"
                rows={report.operating_expenses}
                totalLabel="Total Operating Expenses"
                totalAmount={report.total_operating_expenses}
                currency={currency}
            />

            <div className="flex items-center justify-between rounded-xl bg-[var(--color-app-header-teal)] px-5 py-4 text-white shadow-sm">
                <div>
                    <div className="text-xs font-semibold tracking-wider text-white/80 uppercase">Net Income</div>
                    <div className="text-[11px] text-white/75">
                        {report.from} → {report.to}
                    </div>
                </div>
                <div className="tabular-figures font-mono text-2xl font-bold">
                    {formatMoney(report.net_income, currency)}
                </div>
            </div>
        </div>
    );
}

export function BalanceSheetView({ report, currency }: { report: BalanceSheetReport; currency: string }) {
    const minor = getCurrencyMeta(currency).minorUnits;
    const assetsMinor = safeMoneyToMinorUnits(report.total_assets, minor);
    const liabEqMinor = safeMoneyToMinorUnits(report.total_liabilities_and_equity, minor);
    const balanced = assetsMinor === liabEqMinor;

    const equityRows: ReportAccountLine[] = [
        ...report.equity,
        ...(report.retained_earnings !== undefined
            ? [
                  {
                      account_id: '__retained_earnings',
                      code: 'RE',
                      name: 'Retained Earnings',
                      account_type: 'equity' as const,
                      amount: report.retained_earnings,
                  },
              ]
            : []),
        ...(report.current_period_net_income !== undefined
            ? [
                  {
                      account_id: '__current_net_income',
                      code: 'NI',
                      name: 'Current Period Net Income',
                      account_type: 'equity' as const,
                      amount: report.current_period_net_income,
                  },
              ]
            : []),
    ];

    return (
        <div className="space-y-4">
            <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-slate-200 bg-white px-5 py-3 dark:border-slate-700 dark:bg-slate-800/80">
                <div className="text-xs text-slate-600 dark:text-slate-300">
                    Balance Sheet as of <span className="font-mono font-semibold">{report.as_of}</span>
                </div>
                <span
                    className={`inline-flex items-center gap-1.5 rounded-full px-3 py-1 text-xs font-semibold ${
                        balanced
                            ? 'bg-emerald-50 text-emerald-700 dark:bg-emerald-900/40 dark:text-emerald-300'
                            : 'bg-red-50 text-red-700 dark:bg-red-900/40 dark:text-red-300'
                    }`}
                >
                    {balanced ? <CheckCircle2 className="h-3.5 w-3.5" /> : <AlertTriangle className="h-3.5 w-3.5" />}
                    {balanced ? 'Assets = Liabilities + Equity' : 'Accounting Equation Imbalance'}
                </span>
            </div>

            <StatementSection
                title="Assets"
                rows={report.assets}
                totalLabel="Total Assets"
                totalAmount={report.total_assets}
                currency={currency}
            />

            <StatementSection
                title="Liabilities"
                rows={report.liabilities}
                totalLabel="Total Liabilities"
                totalAmount={report.total_liabilities}
                currency={currency}
            />

            <StatementSection
                title="Equity"
                rows={equityRows}
                totalLabel="Total Equity"
                totalAmount={report.total_equity}
                currency={currency}
            />

            <div className="flex items-center justify-between rounded-xl border border-slate-200 bg-slate-50 px-5 py-3.5 text-sm font-bold dark:border-slate-700 dark:bg-slate-900/50">
                <span className="text-slate-900 dark:text-white">Total Liabilities &amp; Equity</span>
                <MoneyCell amount={report.total_liabilities_and_equity} currency={currency} emphasis />
            </div>
        </div>
    );
}

export function GeneralLedgerView({
    report,
    currency,
    slug,
}: {
    report: GeneralLedgerReport;
    currency: string;
    slug: string;
}) {
    if (report.accounts.length === 0) {
        return (
            <div className="rounded-xl border border-slate-200 bg-white px-5 py-10 text-center text-sm text-slate-500 dark:border-slate-700 dark:bg-slate-800/80 dark:text-slate-400">
                No posted general ledger activity for {report.from} → {report.to}.
            </div>
        );
    }

    return (
        <div className="space-y-4">
            {report.accounts.map((acc) => (
                <div
                    key={acc.account_id}
                    className="overflow-hidden rounded-xl border border-slate-200 bg-white dark:border-slate-700 dark:bg-slate-800/80"
                >
                    <div className="flex flex-wrap items-center justify-between gap-2 border-b border-slate-200 bg-slate-50/80 px-5 py-3 dark:border-slate-700 dark:bg-slate-800">
                        <div className="flex items-center gap-2">
                            <span className="font-mono text-xs font-semibold text-slate-500 dark:text-slate-400">
                                {acc.code}
                            </span>
                            <span className="text-sm font-bold text-slate-900 dark:text-white">{acc.name}</span>
                            <span className="rounded-full bg-slate-200/80 px-2 py-0.5 text-[10px] font-semibold text-slate-600 capitalize dark:bg-slate-700 dark:text-slate-300">
                                {acc.account_type}
                            </span>
                        </div>
                        <div className="flex items-center gap-4 text-xs text-slate-500 dark:text-slate-400">
                            <span>
                                Opening: <MoneyCell amount={acc.opening_balance} currency={currency} />
                            </span>
                            <span>
                                Closing: <MoneyCell amount={acc.closing_balance} currency={currency} emphasis />
                            </span>
                        </div>
                    </div>

                    <div className="scroll-x-shadow overflow-x-auto">
                        <table className="w-full min-w-[680px] text-left text-xs">
                            <thead className="border-b border-slate-100 text-[11px] font-semibold tracking-wider text-slate-400 uppercase dark:border-slate-700/60">
                                <tr>
                                    <th className="px-5 py-2">Date</th>
                                    <th className="px-3 py-2">Entry #</th>
                                    <th className="px-3 py-2">Description</th>
                                    <th className="px-3 py-2 text-right">Debit</th>
                                    <th className="px-3 py-2 text-right">Credit</th>
                                    <th className="px-5 py-2 text-right">Running Balance</th>
                                </tr>
                            </thead>
                            <tbody className="divide-y divide-slate-100 dark:divide-slate-700/50">
                                {acc.entries.map((entry, idx) => (
                                    <tr
                                        key={`${acc.account_id}-${entry.journal_id}-${entry.line_id ?? idx}`}
                                        className="hover:bg-slate-50/60 dark:hover:bg-slate-700/30"
                                    >
                                        <td className="tabular-figures px-5 py-2 font-mono text-slate-600 dark:text-slate-300">
                                            {entry.entry_date}
                                        </td>
                                        <td className="px-3 py-2 font-mono">
                                            <Link
                                                href={workspacePath(slug, `/transactions/${entry.journal_id}`)}
                                                className="font-semibold text-[var(--color-app-header-teal)] hover:underline"
                                            >
                                                {entry.entry_number}
                                            </Link>
                                        </td>
                                        <td className="px-3 py-2 text-slate-800 dark:text-slate-100">
                                            {entry.description}
                                        </td>
                                        <td className="px-3 py-2 text-right">
                                            <MoneyCell amount={entry.debit} currency={currency} />
                                        </td>
                                        <td className="px-3 py-2 text-right">
                                            <MoneyCell amount={entry.credit} currency={currency} />
                                        </td>
                                        <td className="px-5 py-2 text-right">
                                            <MoneyCell amount={entry.running_balance} currency={currency} emphasis />
                                        </td>
                                    </tr>
                                ))}
                            </tbody>
                        </table>
                    </div>
                </div>
            ))}
        </div>
    );
}

export function CashFlowView({ report, currency }: { report: CashFlowReport; currency: string }) {
    const sections = [report.operating, report.investing, report.financing];

    return (
        <div className="space-y-4">
            {sections.map((section) => (
                <div
                    key={section.label}
                    className="overflow-hidden rounded-xl border border-slate-200 bg-white dark:border-slate-700 dark:bg-slate-800/80"
                >
                    <div className="border-b border-slate-100 bg-slate-50/80 px-5 py-2.5 text-xs font-bold tracking-wider text-slate-600 uppercase dark:border-slate-700 dark:bg-slate-800 dark:text-slate-300">
                        {section.label}
                    </div>
                    <div className="divide-y divide-slate-100 dark:divide-slate-700/60">
                        {section.items.length === 0 ? (
                            <div className="px-5 py-4 text-xs text-slate-400">No cash movements in this category.</div>
                        ) : (
                            section.items.map((item, idx) => (
                                <div
                                    key={`${section.label}-${idx}`}
                                    className="flex justify-between px-5 py-2.5 text-sm"
                                >
                                    <span className="text-slate-800 dark:text-slate-100">{item.label}</span>
                                    <MoneyCell amount={item.amount} currency={currency} colored />
                                </div>
                            ))
                        )}
                    </div>
                    <div className="flex items-center justify-between border-t border-slate-200 bg-slate-50/60 px-5 py-3 text-sm font-bold dark:border-slate-700 dark:bg-slate-900/40">
                        <span className="text-slate-800 dark:text-slate-100">Net {section.label}</span>
                        <MoneyCell amount={section.total} currency={currency} emphasis colored />
                    </div>
                </div>
            ))}

            <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
                <div className="rounded-xl border border-slate-200 bg-white px-5 py-4 dark:border-slate-700 dark:bg-slate-800/80">
                    <div className="text-xs font-medium text-slate-500 dark:text-slate-400">Beginning Cash</div>
                    <div className="mt-1 text-xl">
                        <MoneyCell amount={report.beginning_cash} currency={currency} emphasis />
                    </div>
                </div>
                <div className="rounded-xl border border-slate-200 bg-white px-5 py-4 dark:border-slate-700 dark:bg-slate-800/80">
                    <div className="text-xs font-medium text-slate-500 dark:text-slate-400">Net Change in Cash</div>
                    <div className="mt-1 text-xl">
                        <MoneyCell amount={report.net_change_in_cash} currency={currency} emphasis colored />
                    </div>
                </div>
                <div className="rounded-xl bg-[var(--color-app-header-teal)] px-5 py-4 text-white">
                    <div className="text-xs font-medium text-white/80">Ending Cash Balance</div>
                    <div className="tabular-figures mt-1 font-mono text-xl font-bold">
                        {formatMoney(report.ending_cash, currency)}
                    </div>
                </div>
            </div>
        </div>
    );
}
