import { Head, router, usePage } from '@inertiajs/react';
import { X } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import AccountGroupedList from '@/components/ledger/AccountGroupedList';
import AccountSidebar, { buildAccountTree } from '@/components/ledger/AccountSidebar';
import AccountSummaryCard from '@/components/ledger/AccountSummaryCard';
import DateRangeNavigator from '@/components/ledger/DateRangeNavigator';
import LedgerFilters, {
    type FilterOption,
    type LedgerMatchedStatus,
    type LedgerSourceType,
} from '@/components/ledger/LedgerFilters';
import LedgerHeader from '@/components/ledger/LedgerHeader';
import LedgerRow, { LedgerColumnHeader } from '@/components/ledger/LedgerRow';
import LedgerSearchBar, { type FilterChip } from '@/components/ledger/LedgerSearchBar';
import { ManageCloseModal } from '@/components/shared/ManageCloseModal';
import { RealtimeBanner } from '@/components/shared/RealtimeBanner';
import { useSidebar } from '@/components/SidebarContext';
import { useWorkspaceRealtime } from '@/hooks/useWorkspaceRealtime';
import { AppLayout } from '@/layouts/AppLayout';
import { getCurrencyMeta, minorUnitsToMoney, moneyToMinorUnits } from '@/lib/money';
import type {
    AccountItem,
    JournalEntrySummary,
    LedgerAccountBalance,
    LedgerAccountGroup,
    LedgerIndexPageProps,
    LedgerRowData,
    SharedProps,
} from '@/types/books';
import { canClosePeriod, canDraftJournals, canPostJournals, workspacePath } from '@/types/books';

function currentMonthRange(): { from: string; to: string } {
    const now = new Date();
    const y = now.getFullYear();
    const m = now.getMonth();
    const pad = (n: number) => String(n).padStart(2, '0');
    const lastDay = new Date(y, m + 1, 0).getDate();
    return {
        from: `${y}-${pad(m + 1)}-01`,
        to: `${y}-${pad(m + 1)}-${pad(lastDay)}`,
    };
}

function readCsvParam(params: URLSearchParams, key: string): string[] {
    const raw = params.get(key);
    if (!raw) return [];
    return raw
        .split(',')
        .map((s) => s.trim())
        .filter(Boolean);
}

function fallbackBuildFromEntries(
    entries: JournalEntrySummary[],
    accounts: AccountItem[],
    selectedAccountId: string | null,
    currency: string,
    filters: {
        dateFrom: string;
        dateTo: string;
        q: string;
        types: string[];
        statuses: string[];
    },
): {
    rows: LedgerRowData[];
    groups: LedgerAccountGroup[];
    accountBalances: Record<string, LedgerAccountBalance>;
} {
    const accountMap = new Map(accounts.map((a) => [a.id, a]));
    const balances: Record<string, LedgerAccountBalance> = {};
    const minorUnits = getCurrencyMeta(currency).minorUnits;
    const balanceMinor = new Map<string, bigint>();
    const counts = new Map<string, number>();
    const groupRows = new Map<string, LedgerRowData[]>();

    const toMinor = (raw: string): bigint => {
        try {
            return moneyToMinorUnits(raw, minorUnits);
        } catch {
            return 0n;
        }
    };

    const q = filters.q.trim().toLowerCase();
    const filteredEntries = entries.filter((entry) => {
        if (filters.dateFrom && entry.entry_date < filters.dateFrom) return false;
        if (filters.dateTo && entry.entry_date > filters.dateTo) return false;
        if (filters.types.length > 0 && !filters.types.includes(entry.transaction_type)) return false;
        if (filters.statuses.length > 0 && !filters.statuses.includes(entry.status)) return false;
        if (q) {
            const hay =
                `${entry.entry_number} ${entry.description} ${entry.party_name ?? ''} ${entry.reference ?? ''}`.toLowerCase();
            if (!hay.includes(q)) return false;
        }
        return true;
    });

    for (const entry of filteredEntries) {
        const lines = entry.lines ?? [];
        for (const line of lines) {
            const acc = accountMap.get(line.account_id);
            if (!acc) continue;
            const debit = line.debit || '0.00';
            const credit = line.credit || '0.00';
            const normalCredit =
                acc.account_type === 'liability' ||
                acc.account_type === 'equity' ||
                acc.account_type === 'revenue' ||
                acc.account_type === 'other_income';
            const delta = normalCredit ? toMinor(credit) - toMinor(debit) : toMinor(debit) - toMinor(credit);
            balanceMinor.set(acc.id, (balanceMinor.get(acc.id) ?? 0n) + delta);
            counts.set(acc.id, (counts.get(acc.id) ?? 0) + 1);
            balances[acc.id] = {
                balance: minorUnitsToMoney(balanceMinor.get(acc.id) ?? 0n, minorUnits),
                transaction_count: counts.get(acc.id) ?? 0,
            };

            const counterpart = lines.find((l) => l.account_id !== line.account_id);
            const catAcc = counterpart ? accountMap.get(counterpart.account_id) : acc;

            const row: LedgerRowData = {
                id: entry.id,
                entry_number: entry.entry_number,
                reference: entry.reference ?? null,
                entry_date: entry.entry_date,
                transaction_type: entry.transaction_type,
                description: entry.description,
                status: entry.status,
                source: 'manual',
                is_matched: false,
                party_id: entry.party_id ?? null,
                party_name: entry.party_name ?? null,
                category_account_id: catAcc?.id ?? null,
                category_name: catAcc?.name ?? null,
                department_id: null,
                department_name: null,
                location_id: null,
                location_name: null,
                created_by_name: null,
                line_count: lines.length,
                account_debit: debit,
                account_credit: credit,
                running_balance: null,
                currency_code: entry.currency_code || currency,
                total_amount: entry.total_debit,
            };

            const list = groupRows.get(acc.id) ?? [];
            list.push(row);
            groupRows.set(acc.id, list);
        }
    }

    const groups: LedgerAccountGroup[] = [];
    for (const [accId, rList] of groupRows.entries()) {
        const acc = accountMap.get(accId);
        if (!acc) continue;
        const parent = acc.parent_id ? accountMap.get(acc.parent_id) : null;
        groups.push({
            account_id: acc.id,
            account_number: acc.account_number ?? null,
            account_name: acc.name,
            account_type: acc.account_type,
            parent_path: parent ? parent.name : null,
            balance: balances[acc.id]?.balance ?? '0.00',
            total_count: rList.length,
            rows: rList,
            has_more: false,
        });
    }
    groups.sort((a, b) => (a.account_number ?? a.account_name).localeCompare(b.account_number ?? b.account_name));

    const rows = selectedAccountId ? (groupRows.get(selectedAccountId) ?? []) : [];
    return { rows, groups, accountBalances: balances };
}

function LedgerWorkspace(props: LedgerIndexPageProps) {
    const { workspace } = usePage<SharedProps>().props;
    const { collapsed: appSidebarCollapsed, toggle: toggleAppSidebar } = useSidebar();
    const slug = workspace?.slug ?? '';
    const currency = workspace?.functional_currency ?? 'PHP';
    const role = workspace?.role;

    const canCreate = props.can_create ?? canDraftJournals(role);
    const canEdit = props.can_edit ?? canDraftJournals(role);
    const canManageClose = props.can_manage_close ?? canClosePeriod(role);
    const closedThroughDate = props.closed_through_date ?? workspace?.closed_through ?? null;

    const accounts = props.accounts ?? [];
    const parties = props.parties ?? [];
    const departments = props.departments ?? [];
    const locations = props.locations ?? [];

    // Initialize state from URL query params (falling back to server date_range or current month)
    const initialUrl = useMemo(() => {
        if (typeof window === 'undefined') return new URLSearchParams();
        return new URLSearchParams(window.location.search);
    }, []);

    const defaultRange = useMemo(() => props.date_range ?? currentMonthRange(), [props.date_range]);

    const [selectedAccountId, setSelectedAccountId] = useState<string | null>(
        () => initialUrl.get('account_id') || null,
    );
    const [dateFrom, setDateFrom] = useState<string>(() => initialUrl.get('date_from') || defaultRange.from);
    const [dateTo, setDateTo] = useState<string>(() => initialUrl.get('date_to') || defaultRange.to);
    const [searchQuery, setSearchQuery] = useState<string>(() => initialUrl.get('q') || '');
    const [typeFilter, setTypeFilter] = useState<string[]>(() => readCsvParam(initialUrl, 'types'));
    const [statusFilter, setStatusFilter] = useState<string[]>(() => readCsvParam(initialUrl, 'statuses'));
    const [sourceFilter, setSourceFilter] = useState<LedgerSourceType[]>(
        () => readCsvParam(initialUrl, 'sources') as LedgerSourceType[],
    );
    const [matchedFilter, setMatchedFilter] = useState<LedgerMatchedStatus[]>(
        () => readCsvParam(initialUrl, 'matched') as LedgerMatchedStatus[],
    );
    const [amountMin, setAmountMin] = useState<string>(() => initialUrl.get('amount_min') || '');
    const [amountMax, setAmountMax] = useState<string>(() => initialUrl.get('amount_max') || '');
    const [partyFilter, setPartyFilter] = useState<string[]>(() => readCsvParam(initialUrl, 'party_ids'));
    const [departmentFilter, setDepartmentFilter] = useState<string[]>(() =>
        readCsvParam(initialUrl, 'department_ids'),
    );
    const [locationFilter, setLocationFilter] = useState<string[]>(() => readCsvParam(initialUrl, 'location_ids'));
    const [checkedAccountIds, setCheckedAccountIds] = useState<Set<string>>(
        () => new Set(readCsvParam(initialUrl, 'account_ids')),
    );
    const [pageMode, setPageMode] = useState<'view' | 'edit'>(() =>
        initialUrl.get('mode') === 'edit' && canEdit ? 'edit' : 'view',
    );
    const [selectedRowId, setSelectedRowId] = useState<string | null>(() => initialUrl.get('selected') || null);

    const [panelOpen, setPanelOpen] = useState(true);
    const [mobileDrawerOpen, setMobileDrawerOpen] = useState(false);
    const [filtersOpen, setFiltersOpen] = useState(false);
    const [allCollapsed, setAllCollapsed] = useState(false);
    const [closeModalOpen, setCloseModalOpen] = useState(false);
    const [isMobile, setIsMobile] = useState(false);
    const [extraGroupRows, setExtraGroupRows] = useState<Record<string, { rows: LedgerRowData[]; has_more: boolean }>>(
        {},
    );
    const [loadingMoreAccountId, setLoadingMoreAccountId] = useState<string | null>(null);

    const searchInputRef = useRef<HTMLInputElement>(null);
    const isFirstMount = useRef(true);

    // Responsive check for mobile card view
    useEffect(() => {
        if (typeof window === 'undefined') return;
        const mq = window.matchMedia('(max-width: 767px)');
        const update = () => setIsMobile(mq.matches);
        update();
        mq.addEventListener('change', update);
        return () => mq.removeEventListener('change', update);
    }, []);

    // Keyboard shortcuts: `/` focuses search, `n` creates new transaction
    useEffect(() => {
        const onKeyDown = (e: KeyboardEvent) => {
            const tag = (e.target as HTMLElement)?.tagName;
            if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return;
            if (e.key === '/') {
                e.preventDefault();
                searchInputRef.current?.focus();
            } else if (e.key === 'n' && canCreate && slug) {
                e.preventDefault();
                router.visit(workspacePath(slug, '/transactions/create'));
            }
        };
        window.addEventListener('keydown', onKeyDown);
        return () => window.removeEventListener('keydown', onKeyDown);
    }, [canCreate, slug]);

    // Restore URL state on browser back/forward
    useEffect(() => {
        if (typeof window === 'undefined') return;
        const onPopState = () => {
            const params = new URLSearchParams(window.location.search);
            setSelectedAccountId(params.get('account_id') || null);
            setDateFrom(params.get('date_from') || defaultRange.from);
            setDateTo(params.get('date_to') || defaultRange.to);
            setSearchQuery(params.get('q') || '');
            setTypeFilter(readCsvParam(params, 'types'));
            setStatusFilter(readCsvParam(params, 'statuses'));
            setSourceFilter(readCsvParam(params, 'sources') as LedgerSourceType[]);
            setMatchedFilter(readCsvParam(params, 'matched') as LedgerMatchedStatus[]);
            setAmountMin(params.get('amount_min') || '');
            setAmountMax(params.get('amount_max') || '');
            setPartyFilter(readCsvParam(params, 'party_ids'));
            setDepartmentFilter(readCsvParam(params, 'department_ids'));
            setLocationFilter(readCsvParam(params, 'location_ids'));
            setCheckedAccountIds(new Set(readCsvParam(params, 'account_ids')));
            setPageMode(params.get('mode') === 'edit' && canEdit ? 'edit' : 'view');
            setSelectedRowId(params.get('selected') || null);
        };
        window.addEventListener('popstate', onPopState);
        return () => window.removeEventListener('popstate', onPopState);
    }, [defaultRange.from, defaultRange.to, canEdit]);

    // Reset extra loaded group rows when server groups change
    useEffect(() => {
        setExtraGroupRows({});
    }, [props.groups]);

    // Build URL query object and sync via Inertia partial reload
    const buildQueryParams = useCallback(() => {
        const q: Record<string, string> = {};
        if (selectedAccountId) q.account_id = selectedAccountId;
        if (dateFrom) q.date_from = dateFrom;
        if (dateTo) q.date_to = dateTo;
        if (searchQuery.trim()) q.q = searchQuery.trim();
        if (typeFilter.length > 0) q.types = typeFilter.join(',');
        if (statusFilter.length > 0) q.statuses = statusFilter.join(',');
        if (sourceFilter.length > 0) q.sources = sourceFilter.join(',');
        if (matchedFilter.length > 0) q.matched = matchedFilter.join(',');
        if (amountMin.trim()) q.amount_min = amountMin.trim();
        if (amountMax.trim()) q.amount_max = amountMax.trim();
        if (partyFilter.length > 0) q.party_ids = partyFilter.join(',');
        if (departmentFilter.length > 0) q.department_ids = departmentFilter.join(',');
        if (locationFilter.length > 0) q.location_ids = locationFilter.join(',');
        if (checkedAccountIds.size > 0) q.account_ids = Array.from(checkedAccountIds).join(',');
        if (pageMode === 'edit') q.mode = 'edit';
        if (selectedRowId) q.selected = selectedRowId;
        return q;
    }, [
        selectedAccountId,
        dateFrom,
        dateTo,
        searchQuery,
        typeFilter,
        statusFilter,
        sourceFilter,
        matchedFilter,
        amountMin,
        amountMax,
        partyFilter,
        departmentFilter,
        locationFilter,
        checkedAccountIds,
        pageMode,
        selectedRowId,
    ]);

    useEffect(() => {
        if (isFirstMount.current) {
            isFirstMount.current = false;
            return;
        }
        if (!slug) return;
        const timer = window.setTimeout(() => {
            router.get(workspacePath(slug, '/transactions'), buildQueryParams(), {
                preserveState: true,
                preserveScroll: true,
                replace: true,
            });
        }, 180);
        return () => window.clearTimeout(timer);
    }, [slug, buildQueryParams]);

    // Realtime updates
    const { hasPendingUpdate, lastEvent, dismissUpdate, refreshNow } = useWorkspaceRealtime({
        events: ['journal.posted', 'journal.voided', 'journal.amended', 'period.closed', 'period.reopened'],
    });

    // Resolve server-provided Phase 1 props OR fallback from legacy `entries`
    const hasServerLedgerProps =
        props.groups !== undefined || props.rows !== undefined || props.account_balances !== undefined;

    const fallbackData = useMemo(() => {
        if (hasServerLedgerProps) return null;
        return fallbackBuildFromEntries(props.entries ?? [], accounts, selectedAccountId, currency, {
            dateFrom,
            dateTo,
            q: searchQuery,
            types: typeFilter,
            statuses: statusFilter,
        });
    }, [
        hasServerLedgerProps,
        props.entries,
        accounts,
        selectedAccountId,
        currency,
        dateFrom,
        dateTo,
        searchQuery,
        typeFilter,
        statusFilter,
    ]);

    const accountBalances = props.account_balances ?? fallbackData?.accountBalances ?? {};
    const serverRows = props.rows ?? fallbackData?.rows ?? [];
    const serverGroups = props.groups ?? fallbackData?.groups ?? [];

    // Merge any Load More paginated rows per account group
    const mergedGroups = useMemo<LedgerAccountGroup[]>(() => {
        const base = serverGroups.map((g) => {
            const extra = extraGroupRows[g.account_id];
            if (!extra) return g;
            return { ...g, rows: [...g.rows, ...extra.rows], has_more: extra.has_more };
        });
        if (checkedAccountIds.size > 0) {
            return base.filter((g) => checkedAccountIds.has(g.account_id));
        }
        return base;
    }, [serverGroups, extraGroupRows, checkedAccountIds]);

    const countsById = useMemo(() => {
        const out: Record<string, number> = {};
        for (const [id, info] of Object.entries(accountBalances)) {
            out[id] = info.transaction_count;
        }
        return out;
    }, [accountBalances]);

    const accountTree = useMemo(() => buildAccountTree(accounts, countsById), [accounts, countsById]);

    const allAccountsTotalCount = useMemo(
        () => Object.values(accountBalances).reduce((sum, b) => sum + b.transaction_count, 0),
        [accountBalances],
    );

    const totalTransactionCount = useMemo(() => {
        if (selectedAccountId) return serverRows.length;
        return mergedGroups.reduce((acc, g) => acc + g.total_count, 0);
    }, [selectedAccountId, serverRows.length, mergedGroups]);

    const selectedAccount = useMemo(
        () => (selectedAccountId ? (accounts.find((a) => a.id === selectedAccountId) ?? null) : null),
        [accounts, selectedAccountId],
    );

    const partyOptions: FilterOption[] = useMemo(() => parties.map((p) => ({ id: p.id, label: p.name })), [parties]);
    const departmentOptions: FilterOption[] = useMemo(
        () => departments.map((d) => ({ id: d.id, label: d.name })),
        [departments],
    );
    const locationOptions: FilterOption[] = useMemo(
        () => locations.map((l) => ({ id: l.id, label: l.name })),
        [locations],
    );

    const filterChips = useMemo<FilterChip[]>(() => {
        const chips: FilterChip[] = [];
        for (const t of typeFilter) chips.push({ id: `type:${t}`, label: `Type: ${t}`, group: 'type' });
        for (const s of statusFilter) {
            const label = s === 'draft' ? 'Unsettled' : s === 'posted' ? 'Posted' : 'Voided';
            chips.push({ id: `status:${s}`, label: `Status: ${label}`, group: 'status' });
        }
        for (const src of sourceFilter) chips.push({ id: `source:${src}`, label: `Source: ${src}`, group: 'source' });
        for (const m of matchedFilter) chips.push({ id: `matched:${m}`, label: `Match: ${m}`, group: 'matched' });
        if (amountMin) chips.push({ id: 'amount_min', label: `Min: ${amountMin}`, group: 'amount' });
        if (amountMax) chips.push({ id: 'amount_max', label: `Max: ${amountMax}`, group: 'amount' });
        for (const pid of partyFilter) {
            const p = parties.find((x) => x.id === pid);
            chips.push({ id: `party:${pid}`, label: `Party: ${p?.name ?? pid}`, group: 'party' });
        }
        for (const did of departmentFilter) {
            const d = departments.find((x) => x.id === did);
            chips.push({ id: `dept:${did}`, label: `Dept: ${d?.name ?? did}`, group: 'department' });
        }
        for (const lid of locationFilter) {
            const l = locations.find((x) => x.id === lid);
            chips.push({ id: `loc:${lid}`, label: `Loc: ${l?.name ?? lid}`, group: 'location' });
        }
        if (checkedAccountIds.size > 0) {
            chips.push({
                id: 'checked_accounts',
                label: `${checkedAccountIds.size} account${checkedAccountIds.size !== 1 ? 's' : ''} checked`,
                group: 'accounts',
            });
        }
        return chips;
    }, [
        typeFilter,
        statusFilter,
        sourceFilter,
        matchedFilter,
        amountMin,
        amountMax,
        partyFilter,
        departmentFilter,
        locationFilter,
        checkedAccountIds,
        parties,
        departments,
        locations,
    ]);

    const hasActiveFilters = filterChips.length > 0 || searchQuery.trim().length > 0;

    const handleRemoveChip = useCallback((chipId: string) => {
        if (chipId.startsWith('type:')) setTypeFilter((prev) => prev.filter((x) => x !== chipId.slice(5)));
        else if (chipId.startsWith('status:')) setStatusFilter((prev) => prev.filter((x) => x !== chipId.slice(7)));
        else if (chipId.startsWith('source:'))
            setSourceFilter((prev) => prev.filter((x) => x !== chipId.slice(7)) as LedgerSourceType[]);
        else if (chipId.startsWith('matched:'))
            setMatchedFilter((prev) => prev.filter((x) => x !== chipId.slice(8)) as LedgerMatchedStatus[]);
        else if (chipId === 'amount_min') setAmountMin('');
        else if (chipId === 'amount_max') setAmountMax('');
        else if (chipId.startsWith('party:')) setPartyFilter((prev) => prev.filter((x) => x !== chipId.slice(6)));
        else if (chipId.startsWith('dept:')) setDepartmentFilter((prev) => prev.filter((x) => x !== chipId.slice(5)));
        else if (chipId.startsWith('loc:')) setLocationFilter((prev) => prev.filter((x) => x !== chipId.slice(4)));
        else if (chipId === 'checked_accounts') setCheckedAccountIds(new Set());
    }, []);

    const handleClearAllFilters = useCallback(() => {
        setSearchQuery('');
        setTypeFilter([]);
        setStatusFilter([]);
        setSourceFilter([]);
        setMatchedFilter([]);
        setAmountMin('');
        setAmountMax('');
        setPartyFilter([]);
        setDepartmentFilter([]);
        setLocationFilter([]);
        setCheckedAccountIds(new Set());
    }, []);

    const handleToggleCheckAccount = useCallback((_accountId: string, allDescendantIds: string[]) => {
        setCheckedAccountIds((prev) => {
            const next = new Set(prev);
            const allChecked = allDescendantIds.every((id) => next.has(id));
            if (allChecked) {
                for (const id of allDescendantIds) next.delete(id);
            } else {
                for (const id of allDescendantIds) next.add(id);
            }
            return next;
        });
    }, []);

    const handleLoadMoreGroup = useCallback(
        async (accountId: string, currentOffset: number) => {
            if (!slug || loadingMoreAccountId) return;
            setLoadingMoreAccountId(accountId);
            try {
                const params = new URLSearchParams(buildQueryParams());
                params.set('offset', String(currentOffset));
                params.set('limit', '50');
                const res = await fetch(
                    `${workspacePath(slug, `/transactions/grouped/${accountId}`)}?${params.toString()}`,
                    { headers: { Accept: 'application/json' } },
                );
                if (!res.ok) return;
                const data = (await res.json()) as { rows: LedgerRowData[]; has_more: boolean };
                setExtraGroupRows((prev) => {
                    const existing = prev[accountId]?.rows ?? [];
                    return {
                        ...prev,
                        [accountId]: { rows: [...existing, ...(data.rows ?? [])], has_more: Boolean(data.has_more) },
                    };
                });
            } finally {
                setLoadingMoreAccountId(null);
            }
        },
        [slug, loadingMoreAccountId, buildQueryParams],
    );

    const handleOpenRow = useCallback(
        (id: string) => {
            setSelectedRowId(id);
            if (slug) {
                router.visit(workspacePath(slug, `/transactions/${id}`));
            }
        },
        [slug],
    );

    const handleTogglePanel = useCallback(() => {
        if (isMobile) {
            setMobileDrawerOpen((v) => !v);
        } else {
            setPanelOpen((v) => !v);
        }
    }, [isMobile]);

    return (
        <>
            <Head title="Ledger" />

            <div className="flex h-[calc(100vh-1rem)] flex-col overflow-hidden rounded-lg border border-slate-200 bg-white shadow-xs dark:border-slate-700 dark:bg-slate-900">
                {/* Green-gradient Ledger Header */}
                <LedgerHeader
                    mode={pageMode}
                    onModeChange={setPageMode}
                    canEdit={canEdit}
                    onMaximize={toggleAppSidebar}
                    isMaximized={appSidebarCollapsed}
                    panelOpen={panelOpen}
                    onTogglePanel={handleTogglePanel}
                />

                {/* Period Navigator (SmartDateFilter + Month/Quarter/Year tabs + Close + Add Transaction) */}
                <DateRangeNavigator
                    dateFrom={dateFrom}
                    dateTo={dateTo}
                    onDateChange={(from, to) => {
                        setDateFrom(from);
                        setDateTo(to);
                    }}
                    canCreate={canCreate}
                    onAddTransaction={() => slug && router.visit(workspacePath(slug, '/transactions/create'))}
                    canManageClose={canManageClose}
                    onManageClose={() => setCloseModalOpen(true)}
                    closedDate={closedThroughDate}
                />

                {hasPendingUpdate && (
                    <div className="px-4 pt-2">
                        <RealtimeBanner
                            visible={hasPendingUpdate}
                            lastEvent={lastEvent}
                            onRefresh={refreshNow}
                            onDismiss={dismissUpdate}
                        />
                    </div>
                )}

                {pageMode === 'edit' && (
                    <div
                        data-testid="edit-mode-banner"
                        className="flex items-center justify-between border-b border-amber-200 bg-amber-50 px-4 py-1.5 text-xs text-amber-800 dark:border-amber-800/50 dark:bg-amber-950/40 dark:text-amber-200"
                    >
                        <span>
                            <strong>Edit mode</strong> — inline Party/Category/Dimension editing and batch actions
                            arrive in Phase 2.
                        </span>
                        <button
                            type="button"
                            onClick={() => setPageMode('view')}
                            className="cursor-pointer font-semibold underline"
                        >
                            Return to View
                        </button>
                    </div>
                )}

                {/* 3-Panel Body: COA Sidebar + Ledger Main Panel */}
                <div className="relative flex min-h-0 flex-1 overflow-hidden">
                    {/* Desktop COA Sidebar (240px collapsible) */}
                    {panelOpen && (
                        <div className="hidden w-60 shrink-0 md:block">
                            <AccountSidebar
                                accounts={accountTree}
                                selectedAccountId={selectedAccountId}
                                onSelectAccount={(id) => {
                                    setSelectedAccountId(id);
                                }}
                                checkedAccountIds={checkedAccountIds}
                                onToggleCheckAccount={handleToggleCheckAccount}
                                totalCount={allAccountsTotalCount}
                            />
                        </div>
                    )}

                    {/* Mobile COA Drawer */}
                    {mobileDrawerOpen && (
                        <div className="fixed inset-0 z-50 flex md:hidden">
                            <div className="fixed inset-0 bg-slate-900/40" onClick={() => setMobileDrawerOpen(false)} />
                            <div className="relative z-10 flex h-full w-72 max-w-[85vw] flex-col bg-white shadow-xl dark:bg-slate-900">
                                <div className="flex items-center justify-between border-b border-slate-200 px-3 py-2.5 dark:border-slate-700">
                                    <span className="text-xs font-semibold text-slate-800 dark:text-slate-100">
                                        Accounts
                                    </span>
                                    <button
                                        type="button"
                                        onClick={() => setMobileDrawerOpen(false)}
                                        className="rounded p-1 text-slate-400 hover:bg-slate-100 dark:hover:bg-slate-800"
                                    >
                                        <X className="h-4 w-4" />
                                    </button>
                                </div>
                                <div className="min-h-0 flex-1">
                                    <AccountSidebar
                                        accounts={accountTree}
                                        selectedAccountId={selectedAccountId}
                                        onSelectAccount={(id) => {
                                            setSelectedAccountId(id);
                                            setMobileDrawerOpen(false);
                                        }}
                                        checkedAccountIds={checkedAccountIds}
                                        onToggleCheckAccount={handleToggleCheckAccount}
                                        totalCount={totalTransactionCount}
                                    />
                                </div>
                            </div>
                        </div>
                    )}

                    {/* Main Ledger Panel */}
                    <div className="flex min-w-0 flex-1 flex-col overflow-hidden">
                        <LedgerSearchBar
                            transactionCount={totalTransactionCount}
                            searchQuery={searchQuery}
                            onSearchChange={setSearchQuery}
                            searchInputRef={searchInputRef}
                            allCollapsed={allCollapsed}
                            onToggleCollapse={() => setAllCollapsed((v) => !v)}
                            showCollapseToggle={selectedAccountId === null}
                            onToggleFilters={() => setFiltersOpen((v) => !v)}
                            hasActiveFilters={hasActiveFilters}
                            filterChips={filterChips}
                            onRemoveChip={handleRemoveChip}
                            onClearAll={handleClearAllFilters}
                        />

                        {/* Scrollable List Area */}
                        <div className="min-h-0 flex-1 overflow-y-auto">
                            {selectedAccountId === null ? (
                                <AccountGroupedList
                                    groups={mergedGroups}
                                    currency={currency}
                                    allCollapsed={allCollapsed}
                                    selectedRowId={selectedRowId}
                                    onSelectRow={handleOpenRow}
                                    onSelectAccount={(id) => setSelectedAccountId(id)}
                                    onLoadMore={handleLoadMoreGroup}
                                    loadingMoreAccountId={loadingMoreAccountId}
                                    isMobile={isMobile}
                                />
                            ) : (
                                <div className="overflow-x-auto">
                                    {!isMobile && <LedgerColumnHeader showBalance />}
                                    {serverRows.length === 0 ? (
                                        <div className="flex flex-col items-center justify-center px-6 py-16 text-center">
                                            <p className="text-sm font-medium text-slate-600 dark:text-slate-300">
                                                No transactions for this account in the selected period
                                            </p>
                                            <button
                                                type="button"
                                                onClick={() => setSelectedAccountId(null)}
                                                className="mt-2 cursor-pointer text-xs font-medium text-[var(--color-app-header-teal)] hover:underline"
                                            >
                                                Back to All Accounts
                                            </button>
                                        </div>
                                    ) : (
                                        serverRows.map((row) => (
                                            <LedgerRow
                                                key={row.id}
                                                row={row}
                                                currency={currency}
                                                isSelected={selectedRowId === row.id}
                                                showBalance
                                                onClick={() => handleOpenRow(row.id)}
                                                mobile={isMobile}
                                            />
                                        ))
                                    )}
                                </div>
                            )}
                        </div>

                        {/* Single-account bottom summary card */}
                        {selectedAccount && (
                            <AccountSummaryCard
                                accountName={selectedAccount.name}
                                accountNumber={selectedAccount.account_number}
                                accountType={selectedAccount.account_type}
                                balance={accountBalances[selectedAccount.id]?.balance ?? '0.00'}
                                transactionCount={
                                    accountBalances[selectedAccount.id]?.transaction_count ?? serverRows.length
                                }
                                currency={currency}
                            />
                        )}
                    </div>
                </div>
            </div>

            {/* Slide-in Filters Drawer */}
            <LedgerFilters
                isOpen={filtersOpen}
                onClose={() => setFiltersOpen(false)}
                typeFilter={typeFilter}
                onTypeFilterChange={setTypeFilter}
                statusFilter={statusFilter}
                onStatusFilterChange={setStatusFilter}
                sourceFilter={sourceFilter}
                onSourceFilterChange={setSourceFilter}
                matchedFilter={matchedFilter}
                onMatchedFilterChange={setMatchedFilter}
                amountMin={amountMin}
                amountMax={amountMax}
                onAmountMinChange={setAmountMin}
                onAmountMaxChange={setAmountMax}
                partyFilter={partyFilter}
                onPartyFilterChange={setPartyFilter}
                partyOptions={partyOptions}
                departmentFilter={departmentFilter}
                onDepartmentFilterChange={setDepartmentFilter}
                departmentOptions={departmentOptions}
                locationFilter={locationFilter}
                onLocationFilterChange={setLocationFilter}
                locationOptions={locationOptions}
                onClearAll={handleClearAllFilters}
            />

            {/* Period Close Modal */}
            {canPostJournals(role) && slug && (
                <ManageCloseModal open={closeModalOpen} onClose={() => setCloseModalOpen(false)} />
            )}
        </>
    );
}

export default function TransactionsIndex(props: LedgerIndexPageProps) {
    return (
        <AppLayout>
            <LedgerWorkspace {...props} />
        </AppLayout>
    );
}
