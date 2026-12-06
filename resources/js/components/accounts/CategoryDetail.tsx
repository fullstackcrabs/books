import { router } from '@inertiajs/react';
import React from 'react';
import { birIncomeCategoryLabel, subtypeLabel, vatClassificationLabel } from '@/lib/coa';
import { formatMoney, moneyToMinorUnits } from '@/lib/money';
import type { AccountConnection, AccountType, BirTaxMetadata } from '@/types/books';

interface CategoryDetailProps extends BirTaxMetadata {
    id: string;
    name: string;
    accountNumber?: string | null;
    description?: string | null;
    accountType: AccountType;
    subtype?: string | null;
    parentName?: string | null;
    /** Exact decimal string in workspace functional currency. */
    balance?: string | null;
    currency?: string;
    connections?: AccountConnection[];
    isSystem?: boolean;
    isRootCategory?: boolean;
    hasTransactions?: boolean;
    transactionCount?: number;
    onEdit?: () => void;
    onAddChild?: () => void;
    onDelete?: () => void;
    onClose?: () => void;
    detailHref?: string;
}

const typeIcons: Record<AccountType, React.ReactNode> = {
    asset: (
        <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
            <rect x="3" y="3" width="18" height="18" rx="2" />
            <path d="M3 9h18" />
            <path d="M9 21V9" />
        </svg>
    ),
    liability: (
        <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
            <path d="M9 5H7a2 2 0 00-2 2v12a2 2 0 002 2h10a2 2 0 002-2V7a2 2 0 00-2-2h-2" />
            <rect x="9" y="3" width="6" height="4" rx="1" />
        </svg>
    ),
    equity: (
        <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
            <path d="M3 3v18h18" />
            <path d="M7 16l4-8 4 5 5-6" />
        </svg>
    ),
    revenue: (
        <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
            <line x1="12" y1="1" x2="12" y2="23" />
            <path d="M17 5H9.5a3.5 3.5 0 000 7h5a3.5 3.5 0 010 7H6" />
        </svg>
    ),
    expense: (
        <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
            <rect x="2" y="5" width="20" height="14" rx="2" />
            <path d="M2 10h20" />
        </svg>
    ),
    cost_of_revenue: (
        <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
            <path d="M21 16V8a2 2 0 00-1-1.73l-7-4a2 2 0 00-2 0l-7 4A2 2 0 003 8v8a2 2 0 001 1.73l7 4a2 2 0 002 0l7-4A2 2 0 0021 16z" />
        </svg>
    ),
    other_income: (
        <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
            <circle cx="12" cy="12" r="10" />
            <path d="M8 14s1.5 2 4 2 4-2 4-2" />
            <line x1="9" y1="9" x2="9.01" y2="9" />
            <line x1="15" y1="9" x2="15.01" y2="9" />
        </svg>
    ),
    other_expense: (
        <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
            <circle cx="12" cy="12" r="10" />
            <path d="M16 8l-8 8" />
            <path d="M8 8l8 8" />
        </svg>
    ),
};

const SimpleLineChart: React.FC<{ positive?: boolean }> = ({ positive = true }) => {
    const pathData = positive
        ? 'M0,80 Q40,75 80,60 T160,40 T240,20 T300,10'
        : 'M0,20 Q40,30 80,45 T160,60 T240,75 T300,80';

    return (
        <svg viewBox="0 0 300 100" className="h-20 w-full">
            <defs>
                <linearGradient id="coaChartGradient" x1="0%" y1="0%" x2="0%" y2="100%">
                    <stop offset="0%" stopColor={positive ? '#2a9d8f' : '#ef4444'} stopOpacity="0.3" />
                    <stop offset="100%" stopColor={positive ? '#2a9d8f' : '#ef4444'} stopOpacity="0" />
                </linearGradient>
            </defs>
            <path d={`${pathData} L300,100 L0,100 Z`} fill="url(#coaChartGradient)" />
            <path d={pathData} fill="none" stroke={positive ? '#2a9d8f' : '#ef4444'} strokeWidth="2" />
            <circle cx="300" cy={positive ? 10 : 80} r="4" fill={positive ? '#2a9d8f' : '#ef4444'} />
        </svg>
    );
};

const EMPTY_CONNECTIONS: AccountConnection[] = [];

export const CategoryDetail: React.FC<CategoryDetailProps> = ({
    name,
    accountNumber,
    description,
    accountType,
    subtype,
    parentName,
    balance = '0.00',
    currency = 'PHP',
    connections = EMPTY_CONNECTIONS,
    isSystem = false,
    isRootCategory = false,
    hasTransactions = false,
    transactionCount = 0,
    bir_income_category,
    vat_classification,
    is_vat_exempt,
    default_atc_code,
    onEdit,
    onAddChild,
    onDelete,
    detailHref,
}) => {
    const currentMonth = new Date().toLocaleString('en-US', { month: 'long', year: 'numeric' });
    const safeBalance = balance ?? '0.00';
    let isNonNegative = true;
    try {
        isNonNegative = moneyToMinorUnits(safeBalance) >= 0n;
    } catch {
        isNonNegative = true;
    }

    const hasBirMetadata = Boolean(bir_income_category || vat_classification || is_vat_exempt || default_atc_code);

    return (
        <div className="flex w-full shrink-0 flex-col overflow-hidden rounded-2xl bg-[var(--color-app-card)] shadow-[0_4px_24px_rgba(0,0,0,0.08)] lg:min-h-[640px] lg:w-[360px]">
            <div className="flex justify-center bg-[var(--color-app-header-teal)] pt-5 pb-3">
                <div className="flex h-10 w-10 items-center justify-center rounded-lg bg-white/15 text-white">
                    <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
                        <path d="M14 2H6a2 2 0 00-2 2v16a2 2 0 002 2h12a2 2 0 002-2V8z" />
                        <path d="M14 2v6h6" />
                        <line x1="16" y1="13" x2="8" y2="13" />
                        <line x1="16" y1="17" x2="8" y2="17" />
                        <line x1="10" y1="9" x2="8" y2="9" />
                    </svg>
                </div>
            </div>

            <div className="relative px-5 pt-6 pb-4">
                <div className="absolute top-3 right-5 flex items-center gap-1">
                    {detailHref && (
                        <a
                            href={detailHref}
                            onClick={(e) => {
                                e.preventDefault();
                                router.visit(detailHref);
                            }}
                            className="flex h-7 min-h-11 w-7 min-w-11 cursor-pointer items-center justify-center rounded-full border-none bg-transparent text-[#6b7c93] no-underline transition-all hover:bg-[rgba(50,73,127,0.08)] hover:text-indigo-600 lg:min-h-0 lg:min-w-0 dark:text-slate-400 dark:hover:bg-slate-700 dark:hover:text-indigo-400"
                            title="View details"
                            aria-label="View details"
                        >
                            <svg
                                width="14"
                                height="14"
                                viewBox="0 0 24 24"
                                fill="none"
                                stroke="currentColor"
                                strokeWidth="2"
                                strokeLinecap="round"
                                strokeLinejoin="round"
                            >
                                <path d="M18 13v6a2 2 0 01-2 2H5a2 2 0 01-2-2V8a2 2 0 012-2h6" />
                                <polyline points="15 3 21 3 21 9" />
                                <line x1="10" y1="14" x2="21" y2="3" />
                            </svg>
                        </a>
                    )}
                    {onAddChild && (
                        <button
                            type="button"
                            className="flex h-7 min-h-11 w-7 min-w-11 cursor-pointer items-center justify-center rounded-full border-none bg-transparent text-[#6b7c93] transition-all hover:bg-[rgba(50,73,127,0.08)] hover:text-[#32497f] lg:min-h-0 lg:min-w-0 dark:text-slate-400 dark:hover:bg-slate-700 dark:hover:text-slate-200"
                            onClick={onAddChild}
                            title="Add child category"
                            aria-label="Add child category"
                        >
                            <svg
                                width="14"
                                height="14"
                                viewBox="0 0 24 24"
                                fill="none"
                                stroke="currentColor"
                                strokeWidth="2"
                                strokeLinecap="round"
                                strokeLinejoin="round"
                            >
                                <path d="M3 3v10.2c0 1.68 0 2.52.327 3.162a3 3 0 001.311 1.311C5.28 18 6.12 18 7.8 18H15m0 0a3 3 0 106 0 3 3 0 00-6 0M3 8h12m0 0a3 3 0 106 0 3 3 0 00-6 0" />
                            </svg>
                        </button>
                    )}
                    {onEdit && (
                        <button
                            type="button"
                            className="flex h-7 min-h-11 w-7 min-w-11 cursor-pointer items-center justify-center rounded-full border-none bg-transparent text-[#6b7c93] transition-all hover:bg-[rgba(50,73,127,0.08)] hover:text-[#32497f] lg:min-h-0 lg:min-w-0 dark:text-slate-400 dark:hover:bg-slate-700 dark:hover:text-slate-200"
                            onClick={onEdit}
                            title="Edit"
                            aria-label="Edit category"
                        >
                            <svg
                                width="14"
                                height="14"
                                viewBox="0 0 24 24"
                                fill="none"
                                stroke="currentColor"
                                strokeWidth="2"
                                strokeLinecap="round"
                                strokeLinejoin="round"
                            >
                                <path d="M18.5 2.5a2.121 2.121 0 013 3L12 15l-4 1 1-4 9.5-9.5z" />
                            </svg>
                        </button>
                    )}
                    {onDelete && !isSystem && !isRootCategory && (
                        <button
                            type="button"
                            className={`flex h-7 min-h-11 w-7 min-w-11 items-center justify-center rounded-full border-none bg-transparent transition-all lg:min-h-0 lg:min-w-0 ${
                                hasTransactions
                                    ? 'cursor-not-allowed text-gray-300 dark:text-slate-600'
                                    : 'cursor-pointer text-red-400 hover:bg-red-50 hover:text-red-500 dark:hover:bg-red-950/30'
                            }`}
                            onClick={hasTransactions ? undefined : onDelete}
                            title={
                                hasTransactions
                                    ? `Cannot delete — ${transactionCount} transaction${transactionCount !== 1 ? 's' : ''} exist`
                                    : 'Delete'
                            }
                            aria-label="Delete category"
                            disabled={hasTransactions}
                        >
                            <svg
                                width="14"
                                height="14"
                                viewBox="0 0 24 24"
                                fill="none"
                                stroke="currentColor"
                                strokeWidth="2"
                            >
                                <path d="M19 7l-.867 12.142A2 2 0 0116.138 21H7.862a2 2 0 01-1.995-1.858L5 7m5 4v6m4-6v6m1-10V4a1 1 0 00-1-1h-4a1 1 0 00-1 1v3M4 7h16" />
                            </svg>
                        </button>
                    )}
                </div>

                <div className="flex items-start gap-3 pr-16">
                    <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-lg bg-[var(--color-app-header-teal)] text-white">
                        <div className="scale-75">{typeIcons[accountType]}</div>
                    </div>
                    <div className="min-w-0 flex-1">
                        {parentName && (
                            <div className="text-xs font-medium leading-tight text-[var(--color-app-header-teal)]">
                                {parentName}
                            </div>
                        )}
                        <div className="text-lg font-bold leading-snug text-[var(--color-app-text-navy)]">{name}</div>
                        <div className="mt-0.5 flex flex-wrap items-center gap-2">
                            {accountNumber && (
                                <span className="tabular-figures font-mono text-xs text-[var(--color-app-text-light)]">
                                    {accountNumber}
                                </span>
                            )}
                            {subtype && (
                                <span className="rounded bg-slate-100 px-1.5 py-0.5 text-[11px] font-medium text-slate-600 dark:bg-slate-800 dark:text-slate-300">
                                    {subtypeLabel(subtype)}
                                </span>
                            )}
                        </div>
                    </div>
                </div>

                {description && (
                    <p className="mt-3 text-sm leading-relaxed text-[#6b7c93] dark:text-slate-400">{description}</p>
                )}
            </div>

            {/* Tax / BIR Metadata Summary */}
            {hasBirMetadata && (
                <div className="mx-4 mb-4 rounded-xl border border-teal-200/70 bg-teal-50/50 p-3.5 dark:border-teal-900/50 dark:bg-teal-950/20">
                    <div className="mb-2 flex items-center justify-between">
                        <span className="text-xs font-semibold uppercase tracking-wide text-teal-800 dark:text-teal-300">
                            Tax / BIR Metadata
                        </span>
                        {is_vat_exempt && (
                            <span className="rounded-full bg-amber-100 px-2 py-0.5 text-[10px] font-semibold text-amber-800 dark:bg-amber-900/50 dark:text-amber-200">
                                VAT-Exempt
                            </span>
                        )}
                    </div>
                    <dl className="space-y-1.5 text-xs">
                        {bir_income_category && (
                            <div className="flex items-start justify-between gap-2">
                                <dt className="text-slate-500 dark:text-slate-400">BIR Category</dt>
                                <dd className="text-right font-medium text-[var(--color-app-text-navy)]">
                                    {birIncomeCategoryLabel(bir_income_category)}
                                </dd>
                            </div>
                        )}
                        {vat_classification && (
                            <div className="flex items-start justify-between gap-2">
                                <dt className="text-slate-500 dark:text-slate-400">VAT Class</dt>
                                <dd className="text-right font-medium text-[var(--color-app-text-navy)]">
                                    {vatClassificationLabel(vat_classification)}
                                </dd>
                            </div>
                        )}
                        {default_atc_code && (
                            <div className="flex items-start justify-between gap-2">
                                <dt className="text-slate-500 dark:text-slate-400">Default ATC</dt>
                                <dd className="tabular-figures font-mono font-semibold text-[var(--color-app-text-navy)]">
                                    {default_atc_code}
                                </dd>
                            </div>
                        )}
                    </dl>
                </div>
            )}

            {/* Activity / Chart Section */}
            <div className="mx-4 mb-4 flex flex-1 flex-col rounded-xl bg-[#f5f7fb] p-4 dark:bg-slate-800">
                <div className="flex items-center gap-2 text-sm font-semibold text-[var(--color-app-text-navy)]">
                    <div className="origin-left scale-75">{typeIcons[accountType]}</div>
                    <span>{name}</span>
                </div>
                <div className="mt-0.5 text-xs text-[var(--color-app-text-light)]">{currentMonth}</div>

                {hasTransactions ? (
                    <div className="mt-3 flex-1">
                        <div className="mb-2 flex items-center justify-end">
                            <span className="tabular-figures text-xl font-bold text-[var(--color-app-text-navy)]">
                                {formatMoney(safeBalance, currency)}
                            </span>
                        </div>
                        <SimpleLineChart positive={isNonNegative} />
                    </div>
                ) : (
                    <div className="flex flex-1 items-center justify-center py-8">
                        <span className="select-none text-lg font-medium text-gray-300 dark:text-slate-600">
                            No Activity
                        </span>
                    </div>
                )}
            </div>

            {connections.length > 0 && (
                <div className="border-t border-gray-200 px-5 py-4 dark:border-slate-700">
                    <div className="mb-3 text-sm font-semibold text-[#32497f] dark:text-slate-200">Connections</div>
                    {connections.map((conn, idx) => (
                        <div
                            key={`${conn.name}-${idx}`}
                            className={`flex items-center gap-3 py-2 ${idx < connections.length - 1 ? 'border-b border-gray-200 dark:border-slate-700' : ''}`}
                        >
                            <div className="flex h-8 w-8 items-center justify-center rounded-full bg-gray-200 text-xs font-semibold text-[#6b7c93] dark:bg-slate-700 dark:text-slate-300">
                                {conn.logo_url ? (
                                    <img
                                        src={conn.logo_url}
                                        alt={conn.name}
                                        className="h-full w-full rounded-full object-cover"
                                    />
                                ) : (
                                    conn.name.charAt(0).toUpperCase()
                                )}
                            </div>
                            <span className="text-sm text-[#32497f] dark:text-slate-200">{conn.name}</span>
                        </div>
                    ))}
                </div>
            )}
        </div>
    );
};

const filterTypeItems: Array<{
    type: AccountType;
    label: string;
    bg: string;
    color: string;
    icon: React.ReactNode;
}> = [
    { type: 'asset', label: 'Asset', bg: '#e8f5e9', color: '#2e7d32', icon: typeIcons.asset },
    { type: 'revenue', label: 'Revenue', bg: '#e8f5e9', color: '#2e7d32', icon: typeIcons.revenue },
    {
        type: 'other_income',
        label: 'Other Income',
        bg: '#e0f2f1',
        color: '#00695c',
        icon: typeIcons.other_income,
    },
    { type: 'liability', label: 'Liability', bg: '#fce4ec', color: '#c62828', icon: typeIcons.liability },
    {
        type: 'expense',
        label: 'Operating Expenses',
        bg: '#fff3e0',
        color: '#e65100',
        icon: typeIcons.expense,
    },
    {
        type: 'other_expense',
        label: 'Other Expenses',
        bg: '#fce4ec',
        color: '#c62828',
        icon: typeIcons.other_expense,
    },
    { type: 'equity', label: 'Equity', bg: '#e3f2fd', color: '#1565c0', icon: typeIcons.equity },
    {
        type: 'cost_of_revenue',
        label: 'Cost of Revenue',
        bg: '#fff3e0',
        color: '#e65100',
        icon: typeIcons.cost_of_revenue,
    },
];

const EMPTY_ACTIVE_TYPES: AccountType[] = [];

export const CategoryDetailEmpty: React.FC<{
    onTypeClick?: (type: AccountType) => void;
    activeTypes?: AccountType[];
}> = ({ onTypeClick, activeTypes = EMPTY_ACTIVE_TYPES }) => (
    <div className="w-full shrink-0 overflow-hidden rounded-2xl bg-[var(--color-app-card)] shadow-[0_4px_24px_rgba(0,0,0,0.08)] lg:w-[360px]">
        <div className="flex items-center gap-3 rounded-t-xl bg-[var(--color-app-header-teal)] px-5 py-4 text-base font-semibold text-white">
            <span className="font-semibold">Filter by Type</span>
        </div>

        <div className="grid grid-cols-3 gap-4 p-6">
            {filterTypeItems.map((item) => {
                const isActive = activeTypes.includes(item.type);
                return (
                    <button
                        key={item.type}
                        type="button"
                        onClick={() => onTypeClick?.(item.type)}
                        className="flex cursor-pointer flex-col items-center gap-2 border-none bg-transparent p-0"
                    >
                        <div
                            className="flex h-14 w-14 items-center justify-center rounded-xl transition-transform duration-150 hover:scale-105"
                            style={{
                                backgroundColor: isActive ? item.bg : 'var(--color-app-filter-idle, #f0f2f5)',
                                color: isActive ? item.color : '#9ca3af',
                                border: isActive ? `2.5px solid ${item.color}` : '2.5px solid transparent',
                                boxShadow: isActive ? `0 2px 8px ${item.color}33` : 'none',
                            }}
                        >
                            {item.icon}
                        </div>
                        <span
                            className="text-center text-[0.7rem] leading-tight"
                            style={{
                                color: isActive ? item.color : '#6b7c93',
                                fontWeight: isActive ? 700 : 500,
                            }}
                        >
                            {item.label}
                        </span>
                    </button>
                );
            })}
        </div>
    </div>
);

export default CategoryDetail;
