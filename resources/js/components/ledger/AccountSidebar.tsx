import { Check, ChevronRight, Minus, Search } from 'lucide-react';
import { useCallback, useMemo, useState } from 'react';

export interface SidebarAccount {
    id: string;
    name: string;
    account_number?: string | null;
    account_type: string;
    parent_id?: string | null;
    children?: SidebarAccount[];
    transaction_count?: number;
    icon?: string | null;
}

interface AccountSidebarProps {
    accounts: SidebarAccount[];
    selectedAccountId: string | null;
    onSelectAccount: (accountId: string | null) => void;
    checkedAccountIds?: Set<string>;
    onToggleCheckAccount?: (accountId: string, allDescendantIds: string[]) => void;
    totalCount?: number;
    loading?: boolean;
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

function getDescendantIds(account: SidebarAccount): string[] {
    const ids = [account.id];
    if (account.children) {
        for (const child of account.children) {
            ids.push(...getDescendantIds(child));
        }
    }
    return ids;
}

function getRolledUpCount(account: SidebarAccount): number {
    let total = account.transaction_count ?? 0;
    if (account.children) {
        for (const child of account.children) {
            total += getRolledUpCount(child);
        }
    }
    return total;
}

function getCheckState(account: SidebarAccount, checkedIds: Set<string>): 'none' | 'some' | 'all' {
    const allIds = getDescendantIds(account);
    const checkedCount = allIds.filter((id) => checkedIds.has(id)).length;
    if (checkedCount === 0) return 'none';
    if (checkedCount === allIds.length) return 'all';
    return 'some';
}

function filterTree(nodes: SidebarAccount[], query: string): SidebarAccount[] {
    const q = query.trim().toLowerCase();
    if (!q) return nodes;
    const out: SidebarAccount[] = [];
    for (const node of nodes) {
        const filteredChildren = node.children ? filterTree(node.children, q) : [];
        const selfMatch =
            node.name.toLowerCase().includes(q) ||
            (node.account_number ?? '').toLowerCase().includes(q) ||
            node.account_type.toLowerCase().includes(q);
        if (selfMatch || filteredChildren.length > 0) {
            out.push({ ...node, children: filteredChildren });
        }
    }
    return out;
}

export function buildAccountTree(
    flatAccounts: Array<{
        id: string;
        code?: string | null;
        account_number?: string | null;
        name: string;
        account_type: string;
        parent_id?: string | null;
        icon?: string | null;
    }>,
    countsById: Record<string, number>,
): SidebarAccount[] {
    const map = new Map<string, SidebarAccount>();
    for (const a of flatAccounts) {
        map.set(a.id, {
            id: a.id,
            name: a.name,
            account_number: a.account_number ?? a.code ?? null,
            account_type: a.account_type,
            parent_id: a.parent_id ?? null,
            icon: a.icon ?? null,
            transaction_count: countsById[a.id] ?? 0,
            children: [],
        });
    }

    const roots: SidebarAccount[] = [];
    for (const node of map.values()) {
        if (node.parent_id && map.has(node.parent_id)) {
            map.get(node.parent_id)!.children!.push(node);
        } else {
            roots.push(node);
        }
    }

    const sortNodes = (list: SidebarAccount[]) => {
        list.sort((a, b) => (a.account_number ?? a.name).localeCompare(b.account_number ?? b.name));
        for (const n of list) {
            if (n.children && n.children.length > 0) {
                sortNodes(n.children);
            }
        }
    };
    sortNodes(roots);
    return roots;
}

export default function AccountSidebar({
    accounts,
    selectedAccountId,
    onSelectAccount,
    checkedAccountIds,
    onToggleCheckAccount,
    totalCount = 0,
    loading = false,
}: AccountSidebarProps) {
    const [lookup, setLookup] = useState('');
    const [collapsedIds, setCollapsedIds] = useState<Set<string>>(() => new Set());

    const toggleExpand = useCallback((id: string) => {
        setCollapsedIds((prev) => {
            const next = new Set(prev);
            if (next.has(id)) next.delete(id);
            else next.add(id);
            return next;
        });
    }, []);

    const visibleAccounts = useMemo(() => filterTree(accounts, lookup), [accounts, lookup]);
    const hasAnyChecked = (checkedAccountIds?.size ?? 0) > 0;

    return (
        <aside
            data-testid="account-sidebar"
            className="flex h-full w-full flex-col border-r border-slate-200 bg-white dark:border-slate-700 dark:bg-slate-900"
        >
            {/* Lookup search */}
            <div className="border-b border-slate-100 p-2.5 dark:border-slate-800">
                <div className="relative">
                    <Search className="pointer-events-none absolute top-1/2 left-2.5 h-3.5 w-3.5 -translate-y-1/2 text-slate-400" />
                    <input
                        type="text"
                        value={lookup}
                        onChange={(e) => setLookup(e.target.value)}
                        data-testid="coa-sidebar-search"
                        placeholder="Find account…"
                        className="w-full rounded-md border border-slate-200 bg-slate-50 py-1.5 pr-2.5 pl-8 text-xs text-slate-800 placeholder-slate-400 focus:border-[var(--color-app-header-teal)] focus:ring-1 focus:ring-[var(--color-app-header-teal)] focus:outline-none dark:border-slate-700 dark:bg-slate-800 dark:text-slate-100 dark:placeholder-slate-500"
                    />
                </div>
            </div>

            {/* Tree */}
            <div className="flex-1 overflow-y-auto px-1.5 py-2">
                {/* All Accounts row */}
                <button
                    type="button"
                    onClick={() => onSelectAccount(null)}
                    data-testid="sidebar-all-accounts"
                    className={`mb-1 flex w-full cursor-pointer items-center justify-between rounded-md px-2 py-1.5 text-left text-xs font-semibold transition-colors ${
                        selectedAccountId === null
                            ? 'bg-emerald-50 text-emerald-800 dark:bg-emerald-950/50 dark:text-emerald-300'
                            : 'text-slate-700 hover:bg-slate-100 dark:text-slate-200 dark:hover:bg-slate-800'
                    }`}
                >
                    <span>All Accounts</span>
                    <span className="tabular-figures rounded-full bg-slate-100 px-1.5 py-0.5 text-[10px] font-medium text-slate-500 dark:bg-slate-800 dark:text-slate-400">
                        {totalCount}
                    </span>
                </button>

                {loading ? (
                    <div className="space-y-1.5 px-2 py-3">
                        {[1, 2, 3, 4, 5].map((i) => (
                            <div key={i} className="h-6 animate-pulse rounded bg-slate-100 dark:bg-slate-800" />
                        ))}
                    </div>
                ) : visibleAccounts.length === 0 ? (
                    <p className="px-2 py-4 text-center text-xs text-slate-400">No matching accounts</p>
                ) : (
                    <div className="space-y-0.5">
                        {visibleAccounts.map((acc) => (
                            <SidebarTreeNode
                                key={acc.id}
                                account={acc}
                                depth={0}
                                selectedAccountId={selectedAccountId}
                                onSelectAccount={onSelectAccount}
                                checkedAccountIds={checkedAccountIds}
                                hasAnyChecked={hasAnyChecked}
                                onToggleCheckAccount={onToggleCheckAccount}
                                collapsedIds={collapsedIds}
                                onToggleExpand={toggleExpand}
                                forceExpand={lookup.trim().length > 0}
                            />
                        ))}
                    </div>
                )}
            </div>
        </aside>
    );
}

interface SidebarTreeNodeProps {
    account: SidebarAccount;
    depth: number;
    selectedAccountId: string | null;
    onSelectAccount: (accountId: string | null) => void;
    checkedAccountIds?: Set<string>;
    hasAnyChecked: boolean;
    onToggleCheckAccount?: (accountId: string, allDescendantIds: string[]) => void;
    collapsedIds: Set<string>;
    onToggleExpand: (id: string) => void;
    forceExpand: boolean;
}

function SidebarTreeNode({
    account,
    depth,
    selectedAccountId,
    onSelectAccount,
    checkedAccountIds,
    hasAnyChecked,
    onToggleCheckAccount,
    collapsedIds,
    onToggleExpand,
    forceExpand,
}: SidebarTreeNodeProps) {
    const hasChildren = (account.children?.length ?? 0) > 0;
    const isExpanded = forceExpand || !collapsedIds.has(account.id);
    const isSelected = selectedAccountId === account.id;
    const count = getRolledUpCount(account);
    const typeConf = TYPE_COLORS[account.account_type] ?? { bg: '#f1f5f9', text: '#64748b', short: '?' };
    const checkState = checkedAccountIds ? getCheckState(account, checkedAccountIds) : 'none';

    return (
        <div>
            <div
                style={{ paddingLeft: `${depth * 14 + 4}px` }}
                className={`group flex items-center gap-1 rounded-md py-1 pr-1.5 text-xs transition-colors ${
                    isSelected
                        ? 'bg-emerald-50 font-semibold text-emerald-900 dark:bg-emerald-950/50 dark:text-emerald-200'
                        : 'text-slate-700 hover:bg-slate-100/80 dark:text-slate-300 dark:hover:bg-slate-800/70'
                }`}
            >
                {/* Expand chevron */}
                {hasChildren ? (
                    <button
                        type="button"
                        onClick={(e) => {
                            e.stopPropagation();
                            onToggleExpand(account.id);
                        }}
                        className="flex h-4 w-4 shrink-0 cursor-pointer items-center justify-center rounded text-slate-400 hover:text-slate-700 dark:hover:text-slate-200"
                        aria-label={isExpanded ? 'Collapse' : 'Expand'}
                    >
                        <ChevronRight className={`h-3 w-3 transition-transform ${isExpanded ? 'rotate-90' : ''}`} />
                    </button>
                ) : (
                    <span className="h-4 w-4 shrink-0" />
                )}

                {/* Multi-select checkbox (visible on hover or when any checked) */}
                {onToggleCheckAccount && (
                    <button
                        type="button"
                        onClick={(e) => {
                            e.stopPropagation();
                            onToggleCheckAccount(account.id, getDescendantIds(account));
                        }}
                        data-testid={`sidebar-check-${account.id}`}
                        aria-label={`Toggle ${account.name} filter`}
                        className={`flex h-3.5 w-3.5 shrink-0 cursor-pointer items-center justify-center rounded border transition-opacity ${
                            checkState !== 'none'
                                ? 'border-[var(--color-app-header-teal)] bg-[var(--color-app-header-teal)] text-white opacity-100'
                                : hasAnyChecked
                                  ? 'border-slate-300 bg-white opacity-100 hover:border-teal-500 dark:border-slate-600 dark:bg-slate-800'
                                  : 'border-slate-300 bg-white opacity-0 group-hover:opacity-100 hover:border-teal-500 dark:border-slate-600 dark:bg-slate-800'
                        }`}
                    >
                        {checkState === 'all' && <Check className="h-2.5 w-2.5 stroke-[3]" />}
                        {checkState === 'some' && <Minus className="h-2.5 w-2.5 stroke-[3]" />}
                    </button>
                )}

                {/* Account select button */}
                <button
                    type="button"
                    onClick={() => onSelectAccount(account.id)}
                    data-testid={`sidebar-account-${account.id}`}
                    className="flex min-w-0 flex-1 cursor-pointer items-center gap-1.5 text-left"
                >
                    <span
                        className="flex h-4 w-4 shrink-0 items-center justify-center rounded text-[9px] font-bold"
                        style={{ backgroundColor: typeConf.bg, color: typeConf.text }}
                    >
                        {typeConf.short}
                    </span>
                    <span className="truncate">{account.name}</span>
                </button>

                {count > 0 && (
                    <span className="tabular-figures shrink-0 text-[10px] font-medium text-slate-400 dark:text-slate-500">
                        {count}
                    </span>
                )}
            </div>

            {hasChildren && isExpanded && (
                <div className="space-y-0.5">
                    {account.children!.map((child) => (
                        <SidebarTreeNode
                            key={child.id}
                            account={child}
                            depth={depth + 1}
                            selectedAccountId={selectedAccountId}
                            onSelectAccount={onSelectAccount}
                            checkedAccountIds={checkedAccountIds}
                            hasAnyChecked={hasAnyChecked}
                            onToggleCheckAccount={onToggleCheckAccount}
                            collapsedIds={collapsedIds}
                            onToggleExpand={onToggleExpand}
                            forceExpand={forceExpand}
                        />
                    ))}
                </div>
            )}
        </div>
    );
}
