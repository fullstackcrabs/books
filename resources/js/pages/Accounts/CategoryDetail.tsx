import { Head, Link, router, usePage } from '@inertiajs/react';
import { ChevronLeft, ChevronRight, DollarSign, LayoutGrid, Maximize2, Minimize2 } from 'lucide-react';
import { useEffect, useMemo, useState } from 'react';
import { CategoryAreaChart } from '@/components/accounts/category-detail/CategoryAreaChart';
import { CategoryDetailSidebar } from '@/components/accounts/category-detail/CategoryDetailSidebar';
import { NestedSubcategoryTree } from '@/components/accounts/category-detail/NestedSubcategoryTree';
import { computeNextRange, computePrevRange, isNextDisabled, isPrevDisabled } from '@/components/ui/dateRangePresets';
import SmartDateFilter from '@/components/ui/SmartDateFilter';
import { AppLayout } from '@/layouts/AppLayout';
import { type EntityDetailBack, EntityDetailLayout, EntityDetailNotFound } from '@/layouts/EntityDetailLayout';
import { formatMoney, getCurrencyMeta, minorUnitsToMoney, moneyToMinorUnits } from '@/lib/money';
import {
    type CategoryDetailPageProps,
    type CategoryTransactionRow,
    canManageAccounts,
    type SharedProps,
    workspacePath,
} from '@/types/books';

function formatShortDate(date: string): string {
    const d = new Date(`${date}T00:00:00`);
    if (Number.isNaN(d.getTime())) return date;
    return d.toLocaleDateString('en-US', { month: 'short', day: 'numeric' });
}

function safeMinorUnits(raw: string, minorUnits: number): bigint {
    try {
        return moneyToMinorUnits(raw, minorUnits);
    } catch {
        return 0n;
    }
}

export default function CategoryDetailPage({
    can_comment,
    category,
    parent,
    children: childTree,
    date_range,
    summary,
    transactions,
    child_stats,
    child_time_series,
    comments,
}: CategoryDetailPageProps) {
    const { workspace, auth } = usePage<SharedProps>().props;
    const slug = workspace?.slug ?? 'default';
    const currency = workspace?.functional_currency ?? 'PHP';
    const minorUnits = getCurrencyMeta(currency).minorUnits;
    const allowComment = can_comment ?? canManageAccounts(workspace?.role);

    const [activeTab, setActiveTab] = useState<'transactions' | 'subcategories'>('transactions');
    const [isMaximized, setIsMaximized] = useState(false);

    const dateFrom = date_range?.from ?? '';
    const dateTo = date_range?.to ?? '';

    // Reset tab when navigating to a category without subcategories
    useEffect(() => {
        if (activeTab === 'subcategories' && childTree.length === 0) {
            setActiveTab('transactions');
        }
    }, [childTree.length, activeTab]);

    const accountsUrl = workspacePath(slug, '/accounts');
    const backNav: EntityDetailBack = {
        label: 'Back to Categories',
        href: accountsUrl,
        hoverClassName: 'hover:text-indigo-700 dark:hover:text-indigo-400',
    };

    const handleDateChange = (from: string, to: string) => {
        if (!category) return;
        router.get(
            workspacePath(slug, `/accounts/category/${category.id}`),
            { from, to },
            {
                preserveState: true,
                preserveScroll: true,
                only: ['date_range', 'summary', 'transactions', 'child_stats', 'child_time_series'],
            },
        );
    };

    const startYear = dateFrom ? Number(dateFrom.slice(0, 4)) : new Date().getFullYear();
    const endYear = dateTo ? Number(dateTo.slice(0, 4)) : startYear;
    const yearDisplay = startYear === endYear ? String(endYear) : `${startYear} – ${endYear}`;

    // Group transactions by year using exact BigInt minor-unit summation
    const transactionsByYear = useMemo(() => {
        const groups = new Map<number, { transactions: CategoryTransactionRow[]; totalMinor: bigint }>();
        for (const tx of transactions) {
            const yr = Number(tx.entry_date.slice(0, 4)) || endYear;
            const entry = groups.get(yr) ?? { transactions: [], totalMinor: 0n };
            entry.transactions.push(tx);
            entry.totalMinor += safeMinorUnits(tx.total_amount, minorUnits);
            groups.set(yr, entry);
        }
        return Array.from(groups.entries())
            .sort(([a], [b]) => b - a)
            .map(([year, data]) => ({
                year,
                transactions: data.transactions,
                total: minorUnitsToMoney(data.totalMinor, minorUnits),
            }));
    }, [transactions, minorUnits, endYear]);

    const noActivityRanges = useMemo(() => {
        const activeYears = new Set(transactionsByYear.map((g) => g.year));
        const ranges: Array<{ from: number; to: number; count: number }> = [];
        let rangeStart: number | null = null;
        for (let yr = endYear; yr >= startYear; yr--) {
            if (!activeYears.has(yr)) {
                if (rangeStart === null) rangeStart = yr;
            } else if (rangeStart !== null) {
                ranges.push({ from: yr + 1, to: rangeStart, count: rangeStart - yr });
                rangeStart = null;
            }
        }
        if (rangeStart !== null) {
            ranges.push({ from: startYear, to: rangeStart, count: rangeStart - startYear + 1 });
        }
        return ranges;
    }, [transactionsByYear, startYear, endYear]);

    if (!category) {
        return (
            <AppLayout>
                <Head title="Category Not Found" />
                <div className="h-[calc(100dvh-0px)]">
                    <EntityDetailNotFound
                        back={backNav}
                        title="Category not found"
                        action={{ label: '← Back to Accounts', href: accountsUrl }}
                    />
                </div>
            </AppLayout>
        );
    }

    const totalAmount = summary?.total_amount ?? '0';
    const prevDisabled = isPrevDisabled(dateFrom, dateTo);
    const nextDisabled = isNextDisabled(dateFrom, dateTo);

    const renderTransactionContent = () => {
        if (transactionsByYear.length === 0) {
            return (
                <div className="py-12 text-center">
                    <p className="text-sm text-[#94a3b8] dark:text-slate-500">
                        No transactions found for this category during the selected period.
                    </p>
                </div>
            );
        }

        type ListItem =
            | { type: 'group'; year: number; transactions: CategoryTransactionRow[]; total: string }
            | { type: 'noActivity'; from: number; to: number; count: number };

        const items: ListItem[] = [
            ...transactionsByYear.map((g) => ({ type: 'group' as const, ...g })),
            ...noActivityRanges.map((r) => ({ type: 'noActivity' as const, ...r })),
        ];
        items.sort((a, b) => {
            const aYear = a.type === 'group' ? a.year : a.to;
            const bYear = b.type === 'group' ? b.year : b.to;
            return bYear - aYear;
        });

        return (
            <div>
                {items.map((item, idx) => {
                    if (item.type === 'noActivity') {
                        return (
                            <div
                                key={`na-${item.from}-${item.to}`}
                                className="flex items-center justify-between bg-[#f1f5f9] px-5 py-3 dark:bg-slate-800/50"
                            >
                                <span className="text-sm font-bold text-[#475569] dark:text-slate-400">
                                    {item.from === item.to ? item.from : `${item.to} - ${item.from}`}
                                </span>
                                <span className="text-xs font-medium uppercase tracking-wide text-[#94a3b8]">
                                    No activity for {item.count} year{item.count !== 1 ? 's' : ''}
                                </span>
                            </div>
                        );
                    }

                    return (
                        <div key={item.year}>
                            {/* Year header */}
                            <div className="flex items-center justify-between border-b border-[#f1f5f9] px-5 py-3 dark:border-slate-800">
                                <span className="text-base font-bold text-[#1e293b] dark:text-white">{item.year}</span>
                                <div className="text-right">
                                    <span className="tabular-figures text-sm font-semibold text-[#1e293b] dark:text-white">
                                        {formatMoney(item.total, currency)}
                                    </span>
                                    <p className="text-[11px] text-[#94a3b8]">
                                        {item.transactions.length} Transaction
                                        {item.transactions.length !== 1 ? 's' : ''}
                                    </p>
                                </div>
                            </div>

                            {/* Column headers */}
                            {idx === 0 || items[idx - 1]?.type === 'noActivity' ? (
                                <div className="grid grid-cols-12 gap-2 border-b border-[#f1f5f9] px-5 py-2 text-[11px] font-medium uppercase tracking-wide text-[#94a3b8] dark:border-slate-800">
                                    <span className="col-span-2 sm:col-span-1">Date</span>
                                    <span className="col-span-4 sm:col-span-3">Party</span>
                                    <span className="col-span-1">Source</span>
                                    <span className="hidden sm:col-span-3 sm:block">Category</span>
                                    <span className="col-span-2">Department</span>
                                    <span className="col-span-3 text-right sm:col-span-2">Amount</span>
                                </div>
                            ) : null}

                            {/* Transaction rows */}
                            {item.transactions.map((tx) => {
                                const displayParty = tx.party_name || tx.description || 'Unknown Party';
                                const amountMinor = safeMinorUnits(tx.total_amount, minorUnits);
                                const isNeg = amountMinor < 0n;
                                const sourceInitials =
                                    tx.creator_initials ||
                                    (tx.creator_name
                                        ? tx.creator_name.charAt(0).toUpperCase()
                                        : tx.source.charAt(0).toUpperCase());
                                const sourceTooltip = tx.creator_name ? `${tx.creator_name} · ${tx.source}` : tx.source;

                                return (
                                    <Link
                                        key={tx.line_group_id || tx.id}
                                        href={workspacePath(slug, `/transactions/${tx.id}`)}
                                        className="group grid grid-cols-12 items-center gap-2 border-b border-[#f8fafc] px-5 py-3 no-underline transition-colors hover:bg-[#f8fafc] dark:border-slate-800/30 dark:hover:bg-slate-800/50"
                                    >
                                        {/* Date */}
                                        <span className="col-span-2 text-xs text-[#64748b] sm:col-span-1 dark:text-slate-400">
                                            {formatShortDate(tx.entry_date)}
                                        </span>

                                        {/* Party */}
                                        <div className="col-span-4 flex min-w-0 items-center gap-2 sm:col-span-3">
                                            <div className="flex h-7 w-7 shrink-0 items-center justify-center rounded-full bg-[#d35400] text-xs font-bold text-white">
                                                {displayParty.charAt(0).toUpperCase()}
                                            </div>
                                            <div className="min-w-0">
                                                <p className="truncate text-sm font-medium text-[#1e293b] dark:text-white">
                                                    {displayParty}
                                                </p>
                                                <p className="truncate text-[10px] text-[#94a3b8]">
                                                    {tx.description || tx.reference || tx.entry_number}
                                                </p>
                                            </div>
                                        </div>

                                        {/* Source (creator avatar + source label tooltip) */}
                                        <div className="col-span-1 flex items-center" title={sourceTooltip}>
                                            <div className="flex h-6 w-6 shrink-0 items-center justify-center rounded-full bg-blue-500 text-[10px] font-bold text-white">
                                                {sourceInitials.slice(0, 2)}
                                            </div>
                                        </div>

                                        {/* Category */}
                                        <div className="hidden min-w-0 items-center gap-1.5 sm:col-span-3 sm:flex">
                                            <div className="h-1.5 w-1.5 shrink-0 rounded-full bg-[#cbd5e1]" />
                                            <span className="truncate text-sm text-[#475569] dark:text-slate-300">
                                                {tx.category_name || 'Uncategorized'}
                                            </span>
                                        </div>

                                        {/* Department */}
                                        <span className="col-span-2 truncate text-xs text-[#64748b] dark:text-slate-400">
                                            {tx.department_name || '—'}
                                        </span>

                                        {/* Amount */}
                                        <div className="col-span-3 flex items-center justify-end gap-1 sm:col-span-2">
                                            <span
                                                className={`tabular-figures text-sm font-semibold ${
                                                    isNeg
                                                        ? 'text-red-600 dark:text-red-400'
                                                        : 'text-[#1e293b] dark:text-white'
                                                }`}
                                            >
                                                {formatMoney(tx.total_amount, currency)}
                                            </span>
                                        </div>
                                    </Link>
                                );
                            })}
                        </div>
                    );
                })}
            </div>
        );
    };

    return (
        <AppLayout>
            <Head title={`${category.name} — Categories`} />
            <div className="h-[calc(100dvh-0px)]">
                <EntityDetailLayout
                    back={backNav}
                    isMaximized={isMaximized}
                    sideTitle="Category details"
                    side={
                        <CategoryDetailSidebar
                            slug={slug}
                            category={category}
                            parent={parent}
                            comments={comments}
                            canComment={allowComment}
                            currentUserId={auth?.user?.id}
                            workspaceRole={workspace?.role}
                        />
                    }
                >
                    {/* Indigo Gradient Header */}
                    <div className="shrink-0 bg-gradient-to-r from-[#4338ca] to-[#6366f1] px-5 pt-4 pb-4 dark:from-[#312e81] dark:to-[#4f46e5]">
                        {/* Row 1: Avatar + Name */}
                        <div className="mb-3 flex items-center gap-3">
                            <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-full bg-white/20 text-xs font-bold text-white">
                                {category.name.substring(0, 2).toUpperCase()}
                            </div>
                            <h1 className="truncate text-lg font-bold text-white">{category.name}</h1>
                        </div>

                        {/* Row 2: Date Controls + Maximize */}
                        <div className="relative flex h-8 items-center gap-3">
                            <div className="z-10 flex shrink-0 items-center gap-0 rounded-lg bg-white/10">
                                <button
                                    type="button"
                                    aria-label="Previous period"
                                    disabled={prevDisabled}
                                    onClick={() => {
                                        const prev = computePrevRange(dateFrom, dateTo);
                                        handleDateChange(prev.from, prev.to);
                                    }}
                                    className={`flex h-8 w-8 shrink-0 items-center justify-center rounded-l-lg transition-colors ${
                                        prevDisabled
                                            ? 'cursor-not-allowed text-white/20'
                                            : 'cursor-pointer text-white/75 hover:bg-white/10 hover:text-white'
                                    }`}
                                >
                                    <ChevronLeft className="h-3.5 w-3.5" />
                                </button>

                                <SmartDateFilter
                                    dateFrom={dateFrom}
                                    dateTo={dateTo}
                                    onChange={handleDateChange}
                                    className="h-8 rounded-none border-none bg-transparent px-2 text-xs font-medium text-white/80 hover:bg-white/10 hover:text-white"
                                />

                                <button
                                    type="button"
                                    aria-label="Next period"
                                    disabled={nextDisabled}
                                    onClick={() => {
                                        const next = computeNextRange(dateFrom, dateTo);
                                        handleDateChange(next.from, next.to);
                                    }}
                                    className={`flex h-8 w-8 shrink-0 items-center justify-center rounded-r-lg transition-colors ${
                                        nextDisabled
                                            ? 'cursor-not-allowed text-white/20'
                                            : 'cursor-pointer text-white/75 hover:bg-white/10 hover:text-white'
                                    }`}
                                >
                                    <ChevronRight className="h-3.5 w-3.5" />
                                </button>
                            </div>

                            <div className="flex-1" />

                            <div className="relative z-10 flex shrink-0 items-center gap-2">
                                <button
                                    type="button"
                                    aria-label={isMaximized ? 'Restore width' : 'Maximize width'}
                                    onClick={() => setIsMaximized((p) => !p)}
                                    className="flex h-8 w-8 shrink-0 cursor-pointer items-center justify-center rounded-full text-white/60 transition-colors hover:bg-white/10 hover:text-white"
                                >
                                    {isMaximized ? (
                                        <Minimize2 className="h-4 w-4" />
                                    ) : (
                                        <Maximize2 className="h-4 w-4" />
                                    )}
                                </button>
                            </div>
                        </div>
                    </div>

                    {/* Summary + Area Chart */}
                    <div className="max-h-[500px] overflow-hidden border-b border-[#e2e8f0] bg-white px-5 py-4 transition-all duration-300 dark:border-slate-700 dark:bg-[#1e293b]">
                        <div className="mb-3 flex items-start justify-between">
                            <div>
                                <h2 className="text-base font-semibold text-[#1e293b] dark:text-white">
                                    {category.name}
                                </h2>
                                <p className="text-xs text-[#94a3b8]">{yearDisplay}</p>
                            </div>
                            <span className="tabular-figures text-xl font-bold text-[#1e293b] dark:text-white">
                                {formatMoney(totalAmount, currency)}
                            </span>
                        </div>
                        <CategoryAreaChart buckets={summary?.buckets ?? []} currency={currency} />
                    </div>

                    {/* Tab Content */}
                    <div className="flex-1 overflow-y-auto">
                        {activeTab === 'transactions' && renderTransactionContent()}
                        {activeTab === 'subcategories' && childTree.length > 0 && (
                            <div className="p-3">
                                <NestedSubcategoryTree
                                    slug={slug}
                                    nodes={childTree}
                                    childStats={child_stats}
                                    timeSeriesData={child_time_series}
                                    currency={currency}
                                />
                            </div>
                        )}
                    </div>

                    {/* Bottom Tab Bar */}
                    <div className="flex shrink-0 items-center border-t border-[#e2e8f0] bg-white px-4 py-2.5 dark:border-slate-700 dark:bg-[#1e293b]">
                        <div className="flex flex-1 items-center justify-evenly">
                            <button
                                type="button"
                                data-detail-tab="transactions"
                                onClick={() => setActiveTab('transactions')}
                                className={`flex cursor-pointer items-center gap-2 rounded-full px-6 py-2 text-sm font-semibold capitalize transition-all ${
                                    activeTab === 'transactions'
                                        ? 'bg-indigo-500/10 text-indigo-600 dark:text-indigo-400'
                                        : 'text-[#94a3b8] hover:text-[#475569] dark:hover:text-slate-300'
                                }`}
                            >
                                <DollarSign className="h-4 w-4" />
                                Transactions
                            </button>

                            {childTree.length > 0 && (
                                <button
                                    type="button"
                                    data-detail-tab="subcategories"
                                    onClick={() => setActiveTab('subcategories')}
                                    className={`flex cursor-pointer items-center gap-2 rounded-full px-6 py-2 text-sm font-semibold transition-all ${
                                        activeTab === 'subcategories'
                                            ? 'bg-indigo-500/10 text-indigo-600 dark:text-indigo-400'
                                            : 'text-[#94a3b8] hover:text-[#475569] dark:hover:text-slate-300'
                                    }`}
                                >
                                    <LayoutGrid className="h-4 w-4" />
                                    Sub-categories
                                </button>
                            )}
                        </div>
                    </div>
                </EntityDetailLayout>
            </div>
        </AppLayout>
    );
}
