import { BookOpen, CheckCircle2, Landmark, Scale } from 'lucide-react';
import { formatMoney } from '@/lib/money';
import type { ReconComputedSummary } from './helpers';

interface ReconSummaryProps {
    accountKind: string;
    currency: string;
    summary: ReconComputedSummary;
}

function SummaryCard({
    title,
    rows,
    highlight,
    balanced,
}: {
    title: string;
    rows: { label: 'Bank' | 'Ledger'; value: string }[];
    highlight?: string;
    balanced?: boolean;
}) {
    return (
        <div className="flex min-w-[200px] flex-1 flex-col justify-between rounded-xl border border-white/15 bg-white/10 px-4 py-3 shadow-xs">
            <div className="mb-2 flex items-start justify-between">
                <div className="flex items-center gap-2">
                    <div className="flex h-5 w-5 shrink-0 items-center justify-center rounded-full bg-white/20 text-white">
                        {title === 'Ending Balance' ? (
                            <Scale className="h-3 w-3" />
                        ) : (
                            <span className="text-xs font-bold">
                                {title === 'Deposits' || title === 'Charges' ? '+' : '−'}
                            </span>
                        )}
                    </div>
                    <span className="text-[13px] font-semibold text-white">{title}</span>
                </div>
                {highlight && (
                    <span
                        className={`tabular-figures inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[11px] font-bold ${
                            balanced ? 'bg-emerald-400/25 text-emerald-100' : 'bg-amber-400/25 text-amber-100'
                        }`}
                    >
                        {balanced && <CheckCircle2 className="h-3 w-3" />}
                        {highlight}
                    </span>
                )}
            </div>
            <div className="space-y-1">
                {rows.map((row) => (
                    <div key={row.label} className="flex items-center justify-between">
                        <div className="flex items-center gap-1.5 text-white/70">
                            {row.label === 'Bank' ? (
                                <Landmark className="h-3.5 w-3.5" />
                            ) : (
                                <BookOpen className="h-3.5 w-3.5" />
                            )}
                            <span className="text-xs font-medium">{row.label}</span>
                        </div>
                        <span className="tabular-figures font-mono text-[13px] font-semibold text-white">
                            {row.value}
                        </span>
                    </div>
                ))}
            </div>
        </div>
    );
}

export function ReconSummary({ accountKind, currency, summary }: ReconSummaryProps) {
    const isCreditCard = accountKind === 'credit_card';
    const inflowLabel = isCreditCard ? 'Charges' : 'Deposits';
    const outflowLabel = isCreditCard ? 'Payments' : 'Withdrawals';

    return (
        <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
            <SummaryCard
                title={inflowLabel}
                rows={[
                    { label: 'Bank', value: formatMoney(summary.bankDeposits, currency) },
                    { label: 'Ledger', value: formatMoney(summary.ledgerDeposits, currency) },
                ]}
            />
            <SummaryCard
                title={outflowLabel}
                rows={[
                    { label: 'Bank', value: formatMoney(summary.bankWithdrawals, currency) },
                    { label: 'Ledger', value: formatMoney(summary.ledgerWithdrawals, currency) },
                ]}
            />
            <SummaryCard
                title="Ending Balance"
                balanced={summary.isBalanced}
                highlight={summary.isBalanced ? 'Balanced (0.00)' : `Diff ${formatMoney(summary.difference, currency)}`}
                rows={[
                    { label: 'Bank', value: formatMoney(summary.statementEndingBalance, currency) },
                    { label: 'Ledger', value: formatMoney(summary.clearedEndingBalance, currency) },
                ]}
            />
        </div>
    );
}
