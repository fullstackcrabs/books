import { formatMoney } from '@/lib/money';

interface AccountSummaryCardProps {
    accountName: string;
    accountNumber?: string | null;
    accountType: string;
    balance: string;
    transactionCount: number;
    currency: string;
}

const TYPE_COLORS: Record<string, { bg: string; text: string; icon: string }> = {
    asset: { bg: '#dcfce7', text: '#16a34a', icon: 'A' },
    liability: { bg: '#fef3c7', text: '#d97706', icon: 'L' },
    equity: { bg: '#dbeafe', text: '#2563eb', icon: 'E' },
    revenue: { bg: '#d1fae5', text: '#059669', icon: 'R' },
    expense: { bg: '#fee2e2', text: '#dc2626', icon: 'X' },
    cost_of_revenue: { bg: '#fce7f3', text: '#db2777', icon: 'C' },
    other_income: { bg: '#e0e7ff', text: '#4f46e5', icon: 'I' },
    other_expense: { bg: '#fef9c3', text: '#ca8a04', icon: 'O' },
};

function formatTypeName(type: string): string {
    return type
        .split('_')
        .map((w) => w.charAt(0).toUpperCase() + w.slice(1))
        .join(' ');
}

export default function AccountSummaryCard({
    accountName,
    accountNumber,
    accountType,
    balance,
    transactionCount,
    currency,
}: AccountSummaryCardProps) {
    const typeConf = TYPE_COLORS[accountType] ?? { bg: '#f1f5f9', text: '#64748b', icon: '?' };
    const isNegative = balance.trim().startsWith('-');

    return (
        <div
            data-testid="account-summary-card"
            className="flex items-center gap-3 border-t border-slate-200 bg-slate-50/90 px-5 py-3 dark:border-slate-700 dark:bg-slate-800/70"
        >
            <div
                className="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg text-sm font-bold"
                style={{ backgroundColor: typeConf.bg, color: typeConf.text }}
            >
                {typeConf.icon}
            </div>

            <div className="min-w-0 flex-1">
                <span className="block text-[10px] font-medium tracking-wider text-slate-400 uppercase dark:text-slate-500">
                    {formatTypeName(accountType)}
                </span>
                <div className="flex items-center gap-2">
                    <span className="truncate text-sm font-semibold text-slate-900 dark:text-slate-100">
                        {accountName}
                    </span>
                    {accountNumber && (
                        <span className="tabular-figures shrink-0 font-mono text-[11px] text-slate-400 dark:text-slate-500">
                            #{accountNumber}
                        </span>
                    )}
                </div>
            </div>

            <div className="shrink-0 text-right">
                <div
                    className={`tabular-figures font-mono text-base font-bold ${
                        isNegative ? 'text-rose-600 dark:text-rose-400' : 'text-slate-900 dark:text-slate-100'
                    }`}
                >
                    {formatMoney(balance, currency)}
                </div>
                <div className="text-[11px] text-slate-500 dark:text-slate-400">
                    {transactionCount} transaction{transactionCount !== 1 ? 's' : ''}
                </div>
            </div>
        </div>
    );
}
