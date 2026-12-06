import { ChevronDown, ChevronRight } from 'lucide-react';
import { useCallback, useEffect, useState } from 'react';
import { formatMoney } from '@/lib/money';
import type { LedgerAccountGroup } from '@/types/books';
import LedgerRow, { type InlineRowEdit, LedgerColumnHeader, type LedgerInlinePickerOptions } from './LedgerRow';

interface AccountGroupedListProps {
    groups: LedgerAccountGroup[];
    currency: string;
    allCollapsed: boolean;
    selectedRowId: string | null;
    onSelectRow: (id: string) => void;
    onSelectAccount?: (accountId: string) => void;
    onLoadMore?: (accountId: string, currentOffset: number) => void;
    loadingMoreAccountId?: string | null;
    isMobile?: boolean;
    editMode?: boolean;
    canPost?: boolean;
    closedThroughDate?: string | null;
    checkedRowIds?: Set<string>;
    onToggleCheckRow?: (rowId: string) => void;
    onToggleCheckMany?: (rowIds: string[]) => void;
    pendingEdits?: Record<string, InlineRowEdit>;
    onInlineChange?: (rowId: string, lineAccountId: string, patch: Partial<InlineRowEdit>) => void;
    pickerOptions?: LedgerInlinePickerOptions;
}

const TYPE_COLORS: Record<string, { bg: string; text: string; short: string }> = {
    asset: { bg: '#dcfce7', text: '#16a34a', short: 'A' },
    liability: { bg: '#fef3c7', text: '#d97706', short: 'L' },
    equity: { bg: '#dbeafe', text: '#2563eb', short: 'E' },
    revenue: { bg: '#d1fae5', text: '#059669', short: 'R' },
    expense: { bg: '#fee2e2', text: '#dc2626', short: 'X' },
    cost_of_revenue: { bg: '#fce7f3', text: '#db2777', short: 'C' },
    other_income: { bg: '#e0e7ff', text: '#4f46e5', short: 'I' },
    other_expense: { bg: '#fef9c3', text: '#ca8a04', short: 'O' },
};

export default function AccountGroupedList({
    groups,
    currency,
    allCollapsed,
    selectedRowId,
    onSelectRow,
    onSelectAccount,
    onLoadMore,
    loadingMoreAccountId,
    isMobile = false,
    editMode = false,
    canPost = true,
    closedThroughDate,
    checkedRowIds,
    onToggleCheckRow,
    onToggleCheckMany,
    pendingEdits,
    onInlineChange,
    pickerOptions,
}: AccountGroupedListProps) {
    const [collapsedMap, setCollapsedMap] = useState<Record<string, boolean>>({});

    useEffect(() => {
        setCollapsedMap({});
    }, [allCollapsed]);

    const isGroupCollapsed = useCallback(
        (accountId: string) => (accountId in collapsedMap ? collapsedMap[accountId] : allCollapsed),
        [collapsedMap, allCollapsed],
    );

    const toggleGroup = useCallback(
        (accountId: string) => {
            setCollapsedMap((prev) => ({
                ...prev,
                [accountId]: !(accountId in prev ? prev[accountId] : allCollapsed),
            }));
        },
        [allCollapsed],
    );

    if (groups.length === 0) {
        return (
            <div className="flex flex-col items-center justify-center px-6 py-16 text-center">
                <p className="text-sm font-medium text-slate-600 dark:text-slate-300">
                    No transactions match the current period or filters
                </p>
                <p className="mt-1 text-xs text-slate-400 dark:text-slate-500">
                    Try broadening the date range, clearing filters, or adding a new transaction.
                </p>
            </div>
        );
    }

    return (
        <div data-testid="account-grouped-list" className="divide-y divide-slate-200 dark:divide-slate-700">
            {groups.map((group) => {
                const collapsed = isGroupCollapsed(group.account_id);
                const typeConf = TYPE_COLORS[group.account_type] ?? { bg: '#f1f5f9', text: '#64748b', short: '?' };
                const isNegative = group.balance.trim().startsWith('-');
                const remaining = Math.max(0, group.transaction_count - group.transactions.length);
                const parentPathLabel = Array.isArray(group.parent_path)
                    ? group.parent_path.join(' › ')
                    : group.parent_path || '';

                const editableGroupRowIds = group.transactions
                    .filter(
                        (r) =>
                            r.status !== 'void' &&
                            r.status !== 'voided' &&
                            !(r.status === 'posted' && !canPost) &&
                            !(closedThroughDate && r.entry_date <= closedThroughDate),
                    )
                    .map((r) => r.id);
                const allGroupChecked =
                    editableGroupRowIds.length > 0 &&
                    editableGroupRowIds.every((id) => checkedRowIds?.has(id) ?? false);

                return (
                    <section key={group.account_id} data-testid={`account-group-${group.account_id}`}>
                        {/* Sticky Account Group Header */}
                        <div className="sticky top-0 z-10 flex items-center justify-between gap-3 border-b border-slate-200/80 bg-slate-50/95 px-4 py-2.5 backdrop-blur-xs dark:border-slate-700 dark:bg-slate-800/95">
                            <div className="flex min-w-0 items-center gap-2.5">
                                <button
                                    type="button"
                                    onClick={() => toggleGroup(group.account_id)}
                                    aria-label={
                                        collapsed ? `Expand ${group.account_name}` : `Collapse ${group.account_name}`
                                    }
                                    className="flex h-5 w-5 shrink-0 cursor-pointer items-center justify-center rounded text-slate-400 hover:bg-slate-200/60 hover:text-slate-700 dark:hover:bg-slate-700 dark:hover:text-slate-200"
                                >
                                    {collapsed ? (
                                        <ChevronRight className="h-3.5 w-3.5" />
                                    ) : (
                                        <ChevronDown className="h-3.5 w-3.5" />
                                    )}
                                </button>

                                <span
                                    className="flex h-6 w-6 shrink-0 items-center justify-center rounded-md text-[11px] font-bold"
                                    style={{ backgroundColor: typeConf.bg, color: typeConf.text }}
                                >
                                    {typeConf.short}
                                </span>

                                <div className="min-w-0">
                                    {parentPathLabel && (
                                        <div className="truncate text-[10px] text-slate-400 dark:text-slate-500">
                                            {parentPathLabel}
                                        </div>
                                    )}
                                    <div className="flex items-center gap-1.5">
                                        <button
                                            type="button"
                                            onClick={() => onSelectAccount?.(group.account_id)}
                                            className="cursor-pointer truncate text-left text-xs font-semibold text-slate-900 hover:text-[var(--color-app-header-teal)] dark:text-slate-100"
                                        >
                                            {group.account_name}
                                        </button>
                                        {group.account_number && (
                                            <span className="tabular-figures shrink-0 font-mono text-[10px] text-slate-400">
                                                #{group.account_number}
                                            </span>
                                        )}
                                    </div>
                                </div>
                            </div>

                            <div className="flex shrink-0 items-center gap-3">
                                <span className="text-[11px] text-slate-500 dark:text-slate-400">
                                    {group.transaction_count} tx{group.transaction_count !== 1 ? 's' : ''}
                                </span>
                                <span
                                    className={`tabular-figures font-mono text-xs font-bold ${
                                        isNegative
                                            ? 'text-rose-600 dark:text-rose-400'
                                            : 'text-slate-900 dark:text-slate-100'
                                    }`}
                                >
                                    {formatMoney(group.balance, currency)}
                                </span>
                            </div>
                        </div>

                        {/* Group Rows */}
                        {!collapsed && (
                            <div className="overflow-x-auto">
                                {!isMobile && (
                                    <LedgerColumnHeader
                                        showBalance={false}
                                        editMode={editMode}
                                        allChecked={allGroupChecked}
                                        onToggleAll={
                                            editMode && onToggleCheckMany
                                                ? () => onToggleCheckMany(editableGroupRowIds)
                                                : undefined
                                        }
                                    />
                                )}
                                {group.transactions.map((row) => {
                                    const isClosed = Boolean(closedThroughDate && row.entry_date <= closedThroughDate);
                                    const isVoid = row.status === 'void' || row.status === 'voided';
                                    const isPostedLocked = row.status === 'posted' && !canPost;
                                    const isLocked = isClosed || isVoid || isPostedLocked;
                                    const lockReason = isClosed
                                        ? `Closed period (through ${closedThroughDate})`
                                        : isVoid
                                          ? 'Voided journal'
                                          : isPostedLocked
                                            ? 'Requires post_journals permission to edit posted journals'
                                            : undefined;
                                    const editKey = `${row.id}::${group.account_id}`;

                                    return (
                                        <LedgerRow
                                            key={row.line_id ?? `${group.account_id}-${row.id}`}
                                            row={row}
                                            currency={currency}
                                            isSelected={selectedRowId === row.id}
                                            showBalance={false}
                                            onClick={() => onSelectRow(row.id)}
                                            mobile={isMobile}
                                            editMode={editMode}
                                            isChecked={checkedRowIds?.has(row.id) ?? false}
                                            onToggleCheck={
                                                !isLocked && onToggleCheckRow
                                                    ? () => onToggleCheckRow(row.id)
                                                    : undefined
                                            }
                                            isLocked={isLocked}
                                            lockReason={lockReason}
                                            pendingEdit={pendingEdits?.[editKey]}
                                            onInlineChange={
                                                !isLocked && onInlineChange
                                                    ? (patch) => onInlineChange(row.id, group.account_id, patch)
                                                    : undefined
                                            }
                                            pickerOptions={pickerOptions}
                                        />
                                    );
                                })}

                                {group.has_more && onLoadMore && (
                                    <div className="flex justify-center border-t border-slate-100 bg-slate-50/50 py-2 dark:border-slate-800 dark:bg-slate-900/50">
                                        <button
                                            type="button"
                                            disabled={loadingMoreAccountId === group.account_id}
                                            onClick={() => onLoadMore(group.account_id, group.transactions.length)}
                                            className="cursor-pointer rounded-md px-3 py-1 text-xs font-medium text-[var(--color-app-header-teal)] transition-colors hover:bg-teal-50 disabled:opacity-50 dark:hover:bg-teal-950/40"
                                        >
                                            {loadingMoreAccountId === group.account_id
                                                ? 'Loading…'
                                                : `Load more (${remaining} remaining)`}
                                        </button>
                                    </div>
                                )}
                            </div>
                        )}
                    </section>
                );
            })}
        </div>
    );
}
