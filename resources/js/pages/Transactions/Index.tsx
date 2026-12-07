import { Head, router, usePage } from '@inertiajs/react';
import { X } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import AccountGroupedList from '@/components/ledger/AccountGroupedList';
import AccountSidebar, { buildAccountTree } from '@/components/ledger/AccountSidebar';
import AccountSummaryCard from '@/components/ledger/AccountSummaryCard';
import BatchActionBar, { type BatchUpdatePayload } from '@/components/ledger/BatchActionBar';
import DateRangeNavigator from '@/components/ledger/DateRangeNavigator';
import FinancialPackageModal, { type FinancialPackageOptions } from '@/components/ledger/FinancialPackageModal';
import ImportBankTransactionsModal from '@/components/ledger/ImportBankTransactionsModal';
import ImportJournalEntriesModal from '@/components/ledger/ImportJournalEntriesModal';
import InlineEditBar from '@/components/ledger/InlineEditBar';
import LedgerFilters, {
    type FilterOption,
    type LedgerMatchedStatus,
    type LedgerSourceType,
} from '@/components/ledger/LedgerFilters';
import LedgerHeader from '@/components/ledger/LedgerHeader';
import LedgerRow, {
    type InlineRowEdit,
    LedgerColumnHeader,
    type LedgerInlinePickerOptions,
} from '@/components/ledger/LedgerRow';
import LedgerSearchBar, { type FilterChip } from '@/components/ledger/LedgerSearchBar';
import MatchConfirmModal, { type MatchPreviewResult } from '@/components/ledger/MatchConfirmModal';
import { ConfirmModal } from '@/components/shared/ConfirmModal';
import { ManageCloseModal } from '@/components/shared/ManageCloseModal';
import { RealtimeBanner } from '@/components/shared/RealtimeBanner';
import { useSidebar } from '@/components/SidebarContext';
import { useWorkspaceRealtime } from '@/hooks/useWorkspaceRealtime';
import { AppLayout } from '@/layouts/AppLayout';
import { getJsonHeaders } from '@/lib/csrf';
import { parseContentDispositionFilename, triggerBlobDownload } from '@/lib/csv';
import { formatMoney } from '@/lib/money';
import type {
    AccountItem,
    JournalEntrySummary,
    LedgerAccountBalance,
    LedgerAccountGroup,
    LedgerIndexPageProps,
    LedgerRowData,
    PartyItem,
    SharedProps,
} from '@/types/books';
import { canClosePeriod, canDraftJournals, canPostJournals, workspacePath } from '@/types/books';

const SCALE_8 = 100_000_000n;

function parseScale8Strict(raw: string | null | undefined): bigint | null {
    if (!raw) return null;
    const trimmed = raw
        .trim()
        .replace(/^[₱$€£¥\s]+/, '')
        .replaceAll(',', '');
    if (!trimmed) return null;
    const neg = trimmed.startsWith('-');
    const clean = neg ? trimmed.slice(1) : trimmed.startsWith('+') ? trimmed.slice(1) : trimmed;
    if (!/^(\d+(\.\d*)?|\.\d+)$/.test(clean)) return null;
    const [intRaw, fracPart = ''] = clean.split('.');
    const intPart = intRaw || '0';
    const padded = (fracPart + '00000000').slice(0, 8);
    const val = BigInt(intPart) * SCALE_8 + BigInt(padded);
    return neg ? -val : val;
}

function parseScale8(raw: string | null | undefined): bigint {
    return parseScale8Strict(raw) ?? 0n;
}

function formatScale8(value: bigint): string {
    const neg = value < 0n;
    const abs = neg ? -value : value;
    const intPart = abs / SCALE_8;
    const fracPart = String(abs % SCALE_8)
        .padStart(8, '0')
        .replace(/0+$/, '');
    const frac = fracPart.length >= 2 ? fracPart : fracPart.padEnd(2, '0');
    return `${neg ? '-' : ''}${intPart.toString()}.${frac}`;
}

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

function isNormalCreditAccount(accountType: string): boolean {
    return (
        accountType === 'liability' ||
        accountType === 'equity' ||
        accountType === 'revenue' ||
        accountType === 'other_income'
    );
}

function buildParentPath(acc: AccountItem, accountMap: Map<string, AccountItem>): string[] {
    const path: string[] = [];
    const seen = new Set<string>([acc.id]);
    let cur = acc.parent_id ? accountMap.get(acc.parent_id) : undefined;
    while (cur && !seen.has(cur.id)) {
        seen.add(cur.id);
        path.unshift(cur.name);
        cur = cur.parent_id ? accountMap.get(cur.parent_id) : undefined;
    }
    return path;
}

function fallbackBuildFromEntries(
    entries: JournalEntrySummary[],
    accounts: AccountItem[],
    parties: PartyItem[],
    selectedAccountId: string | null,
    currency: string,
    filters: {
        dateFrom: string;
        dateTo: string;
        q: string;
        types: string[];
        statuses: string[];
        sources: LedgerSourceType[];
        matched: LedgerMatchedStatus[];
        amountMin: string;
        amountMax: string;
        partyIds: string[];
        departmentIds: string[];
        locationIds: string[];
    },
): {
    rows: LedgerRowData[];
    openingBalance: string | null;
    groups: LedgerAccountGroup[];
    accountBalances: Record<string, LedgerAccountBalance>;
    derivedParties: FilterOption[];
    derivedDepartments: FilterOption[];
} {
    const accountMap = new Map(accounts.map((a) => [a.id, a]));
    const partyMap = new Map(parties.map((p) => [p.id, p.name]));
    const derivedPartyMap = new Map<string, string>();
    const derivedDeptMap = new Map<string, string>();

    const openingMinor = new Map<string, bigint>();
    const endingMinor = new Map<string, bigint>();
    const filteredCounts = new Map<string, number>();

    // Sort all entries ASC by entry_date, entry_number for deterministic opening & running balances
    const sortedEntries = [...entries].sort(
        (a, b) => a.entry_date.localeCompare(b.entry_date) || a.entry_number.localeCompare(b.entry_number),
    );

    const resolveParty = (
        entry: JournalEntrySummary,
        linePartyId?: string | null,
        linePartyName?: string | null,
        counterpartPartyId?: string | null,
        counterpartPartyName?: string | null,
    ): { id: string | null; name: string | null } => {
        const id = linePartyId ?? entry.party_id ?? counterpartPartyId ?? null;
        const name =
            linePartyName ?? entry.party_name ?? counterpartPartyName ?? (id ? (partyMap.get(id) ?? null) : null);
        return { id, name };
    };

    // Pass 1: compute exact 8-decimal posted opening balances (before dateFrom) and ending balances (<= dateTo)
    for (const entry of sortedEntries) {
        const lines = entry.lines ?? [];
        if (entry.party_id && entry.party_name) derivedPartyMap.set(entry.party_id, entry.party_name);
        for (const l of lines) {
            if (l.party_id && l.party_name) derivedPartyMap.set(l.party_id, l.party_name);
            if (l.dimension_id && l.dimension_name) derivedDeptMap.set(l.dimension_id, l.dimension_name);
        }

        if (entry.status !== 'posted') continue;
        const beforeFrom = Boolean(filters.dateFrom && entry.entry_date < filters.dateFrom);
        const upToEnd = !filters.dateTo || entry.entry_date <= filters.dateTo;

        for (const line of lines) {
            const acc = accountMap.get(line.account_id);
            if (!acc) continue;
            const d8 = parseScale8(line.debit);
            const c8 = parseScale8(line.credit);
            const delta = isNormalCreditAccount(acc.account_type) ? c8 - d8 : d8 - c8;
            if (beforeFrom) {
                openingMinor.set(acc.id, (openingMinor.get(acc.id) ?? 0n) + delta);
            }
            if (upToEnd) {
                endingMinor.set(acc.id, (endingMinor.get(acc.id) ?? 0n) + delta);
            }
        }
    }

    const q = filters.q.trim().toLowerCase();
    const minAmt8 = parseScale8Strict(filters.amountMin);
    const maxAmt8 = parseScale8Strict(filters.amountMax);

    // Pass 2: build per-(entry_id, account_id) aggregated rows in ASC order, accumulating running balance on posted rows
    const runningByAccount = new Map<string, bigint>(openingMinor);
    const groupRowsAsc = new Map<string, LedgerRowData[]>();

    for (const entry of sortedEntries) {
        if (filters.dateFrom && entry.entry_date < filters.dateFrom) continue;
        if (filters.dateTo && entry.entry_date > filters.dateTo) continue;

        const lines = entry.lines ?? [];

        // Aggregate split lines on the same account within one journal so each (entry_id, account_id) has 1 unique row
        const byAccount = new Map<
            string,
            {
                debit8: bigint;
                credit8: bigint;
                accLines: (typeof lines)[number][];
            }
        >();
        for (const line of lines) {
            const acc = accountMap.get(line.account_id);
            if (!acc) continue;
            const cur = byAccount.get(acc.id);
            const d8 = parseScale8(line.debit);
            const c8 = parseScale8(line.credit);
            if (cur) {
                cur.debit8 += d8;
                cur.credit8 += c8;
                cur.accLines.push(line);
            } else {
                byAccount.set(acc.id, { debit8: d8, credit8: c8, accLines: [line] });
            }
        }

        // Advance running balance for posted entries before applying non-date filters
        const postRunningSnapshot = new Map<string, bigint>();
        if (entry.status === 'posted') {
            for (const [accId, agg] of byAccount.entries()) {
                const acc = accountMap.get(accId)!;
                const delta = isNormalCreditAccount(acc.account_type)
                    ? agg.credit8 - agg.debit8
                    : agg.debit8 - agg.credit8;
                const nextBal = (runningByAccount.get(accId) ?? 0n) + delta;
                runningByAccount.set(accId, nextBal);
                postRunningSnapshot.set(accId, nextBal);
            }
        }

        // Apply entry-level filters
        if (filters.types.length > 0 && !filters.types.includes(entry.transaction_type)) continue;
        if (filters.statuses.length > 0 && !filters.statuses.includes(entry.status)) continue;
        if (filters.sources.length > 0 && !filters.sources.includes('manual')) continue;
        if (filters.matched.length > 0 && !filters.matched.includes('unmatched')) continue;

        const entryTotal8 = parseScale8(entry.total_debit);
        if (minAmt8 !== null && entryTotal8 < minAmt8) continue;
        if (maxAmt8 !== null && entryTotal8 > maxAmt8) continue;

        for (const [accId, agg] of byAccount.entries()) {
            const acc = accountMap.get(accId)!;
            const firstLine = agg.accLines[0]!;
            const counterpart = lines.find((l) => l.account_id !== accId);
            const catAcc = counterpart ? accountMap.get(counterpart.account_id) : acc;
            const resolvedParty = resolveParty(
                entry,
                agg.accLines.find((l) => l.party_id || l.party_name)?.party_id ?? firstLine.party_id,
                agg.accLines.find((l) => l.party_name)?.party_name ?? firstLine.party_name,
                counterpart?.party_id,
                counterpart?.party_name,
            );
            const deptLine = agg.accLines.find((l) => l.dimension_id || l.dimension_name);
            const deptId = deptLine?.dimension_id ?? counterpart?.dimension_id ?? null;
            const deptName = deptLine?.dimension_name ?? counterpart?.dimension_name ?? null;

            const allSplitPartyIds = new Set<string>();
            if (resolvedParty.id) allSplitPartyIds.add(resolvedParty.id);
            if (entry.party_id) allSplitPartyIds.add(entry.party_id);
            for (const l of agg.accLines) {
                if (l.party_id) allSplitPartyIds.add(l.party_id);
            }

            const allSplitDeptIds = new Set<string>();
            if (deptId) allSplitDeptIds.add(deptId);
            for (const l of agg.accLines) {
                if (l.dimension_id) allSplitDeptIds.add(l.dimension_id);
            }

            if (filters.partyIds.length > 0 && !filters.partyIds.some((pid) => allSplitPartyIds.has(pid))) {
                continue;
            }
            if (filters.departmentIds.length > 0 && !filters.departmentIds.some((did) => allSplitDeptIds.has(did))) {
                continue;
            }
            if (filters.locationIds.length > 0) {
                continue;
            }
            if (q) {
                const lineText = lines
                    .map((l) => {
                        const la = accountMap.get(l.account_id);
                        return `${l.description ?? ''} ${la?.name ?? ''} ${la?.account_number ?? ''} ${l.party_name ?? ''}`;
                    })
                    .join(' ');
                const hay =
                    `${entry.entry_number} ${entry.description} ${resolvedParty.name ?? ''} ${entry.reference ?? ''} ${lineText}`.toLowerCase();
                if (!hay.includes(q)) continue;
            }

            const runBal = postRunningSnapshot.has(accId) ? formatScale8(postRunningSnapshot.get(accId)!) : null;
            const row: LedgerRowData = {
                id: entry.id,
                line_id: firstLine.id ?? `${entry.id}:${accId}`,
                entry_number: entry.entry_number,
                reference: entry.reference ?? null,
                entry_date: entry.entry_date,
                transaction_type: entry.transaction_type,
                description: entry.description,
                status: entry.status,
                source: 'manual',
                is_matched: false,
                party_id: resolvedParty.id,
                party_name: resolvedParty.name,
                category_account_id: catAcc?.id ?? null,
                category_name: catAcc?.name ?? null,
                department_id: deptId,
                department_name: deptName,
                location_id: null,
                location_name: null,
                created_by_name: null,
                created_by_initials: null,
                line_count: lines.length,
                debit: formatScale8(agg.debit8),
                credit: formatScale8(agg.credit8),
                running_balance: runBal,
                currency_code: entry.currency_code || currency,
                functional_total_debit: entry.total_debit,
            };

            const list = groupRowsAsc.get(accId) ?? [];
            list.push(row);
            groupRowsAsc.set(accId, list);
            filteredCounts.set(accId, (filteredCounts.get(accId) ?? 0) + 1);
        }
    }

    const accountBalances: Record<string, LedgerAccountBalance> = {};
    for (const acc of accounts) {
        accountBalances[acc.id] = {
            balance: formatScale8(endingMinor.get(acc.id) ?? 0n),
            count: filteredCounts.get(acc.id) ?? 0,
        };
    }

    const groups: LedgerAccountGroup[] = [];
    for (const [accId, ascList] of groupRowsAsc.entries()) {
        const acc = accountMap.get(accId);
        if (!acc) continue;
        const descList = [...ascList].reverse();
        groups.push({
            account_id: acc.id,
            account_number: acc.account_number ?? null,
            account_name: acc.name,
            account_type: acc.account_type,
            account_subtype: acc.subtype ?? null,
            parent_path: buildParentPath(acc, accountMap),
            balance: accountBalances[acc.id]?.balance ?? '0.00',
            transaction_count: descList.length,
            transactions: descList,
            has_more: false,
        });
    }
    groups.sort((a, b) => (a.account_number ?? a.account_name).localeCompare(b.account_number ?? b.account_name));

    const selectedAsc = selectedAccountId ? (groupRowsAsc.get(selectedAccountId) ?? []) : [];
    const rows = [...selectedAsc].reverse();
    const openingBalance = selectedAccountId ? formatScale8(openingMinor.get(selectedAccountId) ?? 0n) : null;

    const derivedParties: FilterOption[] = Array.from(derivedPartyMap.entries())
        .map(([id, label]) => ({ id, label }))
        .sort((a, b) => a.label.localeCompare(b.label));
    const derivedDepartments: FilterOption[] = Array.from(derivedDeptMap.entries())
        .map(([id, label]) => ({ id, label }))
        .sort((a, b) => a.label.localeCompare(b.label));

    return { rows, openingBalance, groups, accountBalances, derivedParties, derivedDepartments };
}

function LedgerWorkspace(props: LedgerIndexPageProps) {
    const { workspace } = usePage<SharedProps>().props;
    const { collapsed: appSidebarCollapsed, toggle: toggleAppSidebar } = useSidebar();
    const slug = workspace?.slug ?? '';
    const currency = workspace?.functional_currency ?? 'PHP';
    const role = workspace?.role;

    const canCreate = props.can_draft ?? props.can_create ?? canDraftJournals(role);
    const canEdit = props.can_draft ?? props.can_edit ?? canDraftJournals(role);
    const canPost = props.can_post ?? canPostJournals(role);
    const canManageClose = props.can_close_period ?? props.can_manage_close ?? canClosePeriod(role);
    const closedThroughDate = props.closed_through_date ?? workspace?.closed_through ?? null;

    const accounts = props.accounts ?? [];
    const parties = props.parties ?? [];
    const departments = props.departments ?? [];
    const locations = props.locations ?? [];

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
    const [financialPkgOpen, setFinancialPkgOpen] = useState(false);
    const [importBankOpen, setImportBankOpen] = useState(false);
    const [importJournalOpen, setImportJournalOpen] = useState(false);
    const [exportLoading, setExportLoading] = useState<'csv' | 'package' | null>(null);
    const [isMobile, setIsMobile] = useState(false);
    const [extraGroupRows, setExtraGroupRows] = useState<
        Record<string, { transactions: LedgerRowData[]; has_more: boolean }>
    >({});
    const [loadingMoreAccountId, setLoadingMoreAccountId] = useState<string | null>(null);

    const searchInputRef = useRef<HTMLInputElement>(null);
    const isFirstMount = useRef(true);

    useEffect(() => {
        if (typeof window === 'undefined') return;
        const mq = window.matchMedia('(max-width: 767px)');
        const update = () => setIsMobile(mq.matches);
        update();
        mq.addEventListener('change', update);
        return () => mq.removeEventListener('change', update);
    }, []);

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

    useEffect(() => {
        setExtraGroupRows({});
    }, [props.groups]);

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

    const { hasPendingUpdate, lastEvent, dismissUpdate, refreshNow } = useWorkspaceRealtime({
        events: ['journal.posted', 'journal.voided', 'journal.amended', 'period.closed', 'period.reopened'],
    });

    const hasServerLedgerProps =
        props.groups !== undefined || props.rows !== undefined || props.account_balances !== undefined;

    const fallbackData = useMemo(() => {
        if (hasServerLedgerProps) return null;
        return fallbackBuildFromEntries(props.entries ?? [], accounts, parties, selectedAccountId, currency, {
            dateFrom,
            dateTo,
            q: searchQuery,
            types: typeFilter,
            statuses: statusFilter,
            sources: sourceFilter,
            matched: matchedFilter,
            amountMin,
            amountMax,
            partyIds: partyFilter,
            departmentIds: departmentFilter,
            locationIds: locationFilter,
        });
    }, [
        hasServerLedgerProps,
        props.entries,
        accounts,
        parties,
        selectedAccountId,
        currency,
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
    ]);

    const accountBalances = props.account_balances ?? fallbackData?.accountBalances ?? {};
    const serverRows = props.rows ?? fallbackData?.rows ?? [];
    const openingBalance = props.opening_balance ?? fallbackData?.openingBalance ?? null;
    const serverGroups = props.groups ?? fallbackData?.groups ?? [];

    const mergedGroups = useMemo<LedgerAccountGroup[]>(() => {
        const base = serverGroups.map((g) => {
            const extra = extraGroupRows[g.account_id];
            if (!extra) return g;
            return {
                ...g,
                transactions: [...g.transactions, ...extra.transactions],
                has_more: extra.has_more,
            };
        });
        if (checkedAccountIds.size > 0) {
            return base.filter((g) => checkedAccountIds.has(g.account_id));
        }
        return base;
    }, [serverGroups, extraGroupRows, checkedAccountIds]);

    const countsById = useMemo(() => {
        const out: Record<string, number> = {};
        for (const [id, info] of Object.entries(accountBalances)) {
            out[id] = info.count;
        }
        return out;
    }, [accountBalances]);

    const accountTree = useMemo(() => buildAccountTree(accounts, countsById), [accounts, countsById]);

    const allAccountsTotalCount = useMemo(
        () => Object.values(accountBalances).reduce((sum, b) => sum + b.count, 0),
        [accountBalances],
    );

    const totalTransactionCount = useMemo(() => {
        if (selectedAccountId) return serverRows.length;
        return mergedGroups.reduce((acc, g) => acc + g.transaction_count, 0);
    }, [selectedAccountId, serverRows.length, mergedGroups]);

    const selectedAccount = useMemo(
        () => (selectedAccountId ? (accounts.find((a) => a.id === selectedAccountId) ?? null) : null),
        [accounts, selectedAccountId],
    );

    const partyOptions: FilterOption[] = useMemo(
        () =>
            parties.length > 0
                ? parties.map((p) => ({ id: p.id, label: p.name }))
                : (fallbackData?.derivedParties ?? []),
        [parties, fallbackData?.derivedParties],
    );
    const departmentOptions: FilterOption[] = useMemo(
        () =>
            departments.length > 0
                ? departments.map((d) => ({ id: d.id, label: d.name }))
                : (fallbackData?.derivedDepartments ?? []),
        [departments, fallbackData?.derivedDepartments],
    );
    const locationOptions: FilterOption[] = useMemo(
        () => locations.map((l) => ({ id: l.id, label: l.name })),
        [locations],
    );

    // Phase 2: Edit mode state (inline edits, row selection, batch actions, match modal)
    const [checkedRowIds, setCheckedRowIds] = useState<Set<string>>(() => new Set());
    const [pendingEdits, setPendingEdits] = useState<
        Record<string, InlineRowEdit & { rowId: string; line_account_id?: string }>
    >({});
    const [isApplyingBatch, setIsApplyingBatch] = useState(false);
    const [isDeletingBatch, setIsDeletingBatch] = useState(false);
    const [deleteConfirmOpen, setDeleteConfirmOpen] = useState(false);
    const [matchPair, setMatchPair] = useState<[LedgerRowData, LedgerRowData] | null>(null);
    const [isPreviewingMatch, setIsPreviewingMatch] = useState(false);
    const [isMergingMatch, setIsMergingMatch] = useState(false);
    const [actionBanner, setActionBanner] = useState<{
        tone: 'success' | 'warning' | 'error';
        message: string;
        details?: string[];
    } | null>(null);

    const handleModeChange = useCallback((nextMode: 'view' | 'edit') => {
        setPageMode(nextMode);
        if (nextMode === 'view') {
            setCheckedRowIds(new Set());
            setPendingEdits({});
        }
    }, []);

    useEffect(() => {
        setCheckedRowIds(new Set());
        setPendingEdits({});
    }, [selectedAccountId, dateFrom, dateTo]);

    const pickerOptions = useMemo<LedgerInlinePickerOptions>(
        () => ({
            partyOptions: partyOptions.map((p) => ({ value: p.id, label: p.label })),
            categoryOptions: accounts
                .filter((a) => a.is_active)
                .map((a) => ({
                    value: a.id,
                    label: a.account_number ? `${a.account_number} · ${a.name}` : a.name,
                    group: a.account_type,
                })),
            departmentOptions: departmentOptions.map((d) => ({ value: d.id, label: d.label })),
            locationOptions: locationOptions.map((l) => ({ value: l.id, label: l.label })),
        }),
        [partyOptions, accounts, departmentOptions, locationOptions],
    );

    const isRowLockedForEdit = useCallback(
        (row: LedgerRowData): { locked: boolean; reason?: string } => {
            if (row.status === 'void' || row.status === 'voided') {
                return { locked: true, reason: 'Voided journal cannot be edited' };
            }
            if (row.status === 'posted' && !canPost) {
                return { locked: true, reason: 'Requires post_journals permission to edit posted journals' };
            }
            if (closedThroughDate && row.entry_date <= closedThroughDate) {
                return { locked: true, reason: `Period closed through ${closedThroughDate}` };
            }
            return { locked: false };
        },
        [closedThroughDate, canPost],
    );

    const visibleRowsById = useMemo(() => {
        const map = new Map<string, LedgerRowData>();
        if (selectedAccountId !== null) {
            for (const row of serverRows) {
                if (!map.has(row.id)) map.set(row.id, row);
            }
        } else {
            for (const g of mergedGroups) {
                for (const row of g.transactions) {
                    if (!map.has(row.id)) map.set(row.id, row);
                }
            }
        }
        return map;
    }, [selectedAccountId, serverRows, mergedGroups]);

    const checkedTransactions = useMemo<LedgerRowData[]>(() => {
        const list: LedgerRowData[] = [];
        for (const id of checkedRowIds) {
            const row = visibleRowsById.get(id);
            if (row) list.push(row);
        }
        return list;
    }, [checkedRowIds, visibleRowsById]);

    const singleAccountEditableIds = useMemo(() => {
        if (selectedAccountId === null) return [];
        const ids: string[] = [];
        const seen = new Set<string>();
        for (const row of serverRows) {
            if (seen.has(row.id)) continue;
            if (!isRowLockedForEdit(row).locked) {
                seen.add(row.id);
                ids.push(row.id);
            }
        }
        return ids;
    }, [selectedAccountId, serverRows, isRowLockedForEdit]);

    const handleToggleCheckRow = useCallback((rowId: string) => {
        setCheckedRowIds((prev) => {
            const next = new Set(prev);
            if (next.has(rowId)) next.delete(rowId);
            else next.add(rowId);
            return next;
        });
    }, []);

    const handleToggleCheckMany = useCallback((rowIds: string[]) => {
        if (rowIds.length === 0) return;
        setCheckedRowIds((prev) => {
            const next = new Set(prev);
            const allSelected = rowIds.every((id) => next.has(id));
            if (allSelected) {
                for (const id of rowIds) next.delete(id);
            } else {
                for (const id of rowIds) next.add(id);
            }
            return next;
        });
    }, []);

    const handleInlineChange = useCallback((rowId: string, lineAccountId: string, patch: Partial<InlineRowEdit>) => {
        const editKey = `${rowId}::${lineAccountId}`;
        setPendingEdits((prev) => ({
            ...prev,
            [editKey]: {
                ...prev[editKey],
                ...patch,
                rowId,
                line_account_id: lineAccountId,
            },
        }));
    }, []);

    const pendingEditCount = useMemo(() => Object.keys(pendingEdits).length, [pendingEdits]);

    const handleApplyInlineEdits = useCallback(async () => {
        if (!slug || pendingEditCount === 0 || isApplyingBatch) return;
        setIsApplyingBatch(true);
        setActionBanner(null);
        let totalUpdated = 0;
        const errors: string[] = [];
        const remaining: Record<string, InlineRowEdit & { rowId: string; line_account_id?: string }> = {};

        try {
            // Apply dimension-only line edits before party/category reclassifications or amendments on the same journal
            const orderedEntries = Object.entries(pendingEdits).sort(([, a], [, b]) => {
                const aAmends = a.party_id !== undefined || a.account_id !== undefined ? 1 : 0;
                const bAmends = b.party_id !== undefined || b.account_id !== undefined ? 1 : 0;
                return aAmends - bAmends;
            });
            for (const [editKey, edit] of orderedEntries) {
                const updates: BatchUpdatePayload = {};
                if (edit.party_id !== undefined) updates.party_id = edit.party_id;
                if (edit.account_id !== undefined) updates.account_id = edit.account_id;
                if (edit.department_id !== undefined) updates.department_id = edit.department_id;
                if (edit.location_id !== undefined) updates.location_id = edit.location_id;

                if (Object.keys(updates).length === 0) continue;

                const body: Record<string, unknown> = {
                    ids: [edit.rowId],
                    updates,
                };
                if (edit.line_account_id) {
                    body.line_account_id = edit.line_account_id;
                }

                const res = await fetch(workspacePath(slug, '/transactions/batch'), {
                    method: 'PATCH',
                    headers: getJsonHeaders(),
                    body: JSON.stringify(body),
                });
                if (!res.ok) {
                    const errBody = (await res.json().catch(() => null)) as { message?: string; error?: string } | null;
                    errors.push(errBody?.message || errBody?.error || `Failed to update transaction (${res.status})`);
                    remaining[editKey] = edit;
                    continue;
                }
                const data = (await res.json()) as {
                    updated_count: number;
                    skipped_ids?: string[];
                    errors?: Array<{ id: string; message: string }>;
                };
                if (typeof data.updated_count !== 'number') {
                    throw new Error('Unexpected batch update response from the server.');
                }
                totalUpdated += data.updated_count ?? 0;
                if (data.errors && data.errors.length > 0) {
                    for (const e of data.errors) errors.push(e.message);
                    remaining[editKey] = edit;
                }
            }

            setPendingEdits(remaining);
            if (errors.length > 0 && totalUpdated > 0) {
                setActionBanner({
                    tone: 'warning',
                    message: `Updated ${totalUpdated} transaction${totalUpdated !== 1 ? 's' : ''}; ${errors.length} could not be updated.`,
                    details: errors.slice(0, 5),
                });
            } else if (errors.length > 0) {
                setActionBanner({
                    tone: 'error',
                    message: errors[0],
                    details: errors.slice(1, 5),
                });
            } else if (totalUpdated > 0) {
                setActionBanner({
                    tone: 'success',
                    message: `Updated ${totalUpdated} transaction${totalUpdated !== 1 ? 's' : ''}.`,
                });
            }

            if (totalUpdated > 0) {
                router.reload();
            }
        } catch (err) {
            setActionBanner({
                tone: 'error',
                message: err instanceof Error ? err.message : 'Failed to apply inline edits.',
            });
        } finally {
            setIsApplyingBatch(false);
        }
    }, [slug, pendingEditCount, pendingEdits, isApplyingBatch]);

    const handleBatchApply = useCallback(
        async (updates: BatchUpdatePayload) => {
            const visibleIds = checkedTransactions.map((r) => r.id);
            if (!slug || visibleIds.length === 0 || isApplyingBatch) return;
            setIsApplyingBatch(true);
            setActionBanner(null);
            try {
                const body: Record<string, unknown> = {
                    ids: visibleIds,
                    updates,
                };
                if (selectedAccountId) {
                    body.line_account_id = selectedAccountId;
                }
                const res = await fetch(workspacePath(slug, '/transactions/batch'), {
                    method: 'PATCH',
                    headers: getJsonHeaders(),
                    body: JSON.stringify(body),
                });
                if (!res.ok) {
                    const errBody = (await res.json().catch(() => null)) as { message?: string; error?: string } | null;
                    setActionBanner({
                        tone: 'error',
                        message: errBody?.message || errBody?.error || `Batch update failed (${res.status}).`,
                    });
                    return;
                }
                const data = (await res.json()) as {
                    updated_count: number;
                    skipped_ids?: string[];
                    errors?: Array<{ id: string; message: string }>;
                };
                if (typeof data.updated_count !== 'number') {
                    throw new Error('Unexpected batch update response from the server.');
                }
                const errMsgs = (data.errors ?? []).map((e) => e.message);
                if (data.updated_count > 0 && errMsgs.length > 0) {
                    setActionBanner({
                        tone: 'warning',
                        message: `Updated ${data.updated_count} transaction${data.updated_count !== 1 ? 's' : ''}; ${errMsgs.length} skipped.`,
                        details: errMsgs.slice(0, 5),
                    });
                } else if (errMsgs.length > 0) {
                    setActionBanner({
                        tone: 'error',
                        message: errMsgs[0],
                        details: errMsgs.slice(1, 5),
                    });
                } else {
                    setActionBanner({
                        tone: 'success',
                        message: `Updated ${data.updated_count} transaction${data.updated_count !== 1 ? 's' : ''}.`,
                    });
                }
                setCheckedRowIds(new Set());
                if (data.updated_count > 0) {
                    router.reload();
                }
            } catch (err) {
                setActionBanner({
                    tone: 'error',
                    message: err instanceof Error ? err.message : 'Batch update failed.',
                });
            } finally {
                setIsApplyingBatch(false);
            }
        },
        [slug, checkedTransactions, selectedAccountId, isApplyingBatch],
    );

    const handleBatchDeleteConfirm = useCallback(async () => {
        const visibleIds = checkedTransactions.map((r) => r.id);
        if (!slug || visibleIds.length === 0 || isDeletingBatch) return;
        setIsDeletingBatch(true);
        setActionBanner(null);
        try {
            const res = await fetch(workspacePath(slug, '/transactions/batch'), {
                method: 'DELETE',
                headers: getJsonHeaders(),
                body: JSON.stringify({ ids: visibleIds }),
            });
            if (!res.ok) {
                const errBody = (await res.json().catch(() => null)) as { message?: string; error?: string } | null;
                setActionBanner({
                    tone: 'error',
                    message: errBody?.message || errBody?.error || `Batch delete failed (${res.status}).`,
                });
                return;
            }
            const data = (await res.json()) as {
                deleted_count: number;
                skipped_ids?: string[];
                errors?: Array<{ id: string; message: string }>;
            };
            if (typeof data.deleted_count !== 'number') {
                throw new Error('Unexpected batch delete response from the server.');
            }
            const errMsgs = (data.errors ?? []).map((e) => e.message);
            if (data.deleted_count > 0 && errMsgs.length > 0) {
                setActionBanner({
                    tone: 'warning',
                    message: `Deleted ${data.deleted_count} draft transaction${data.deleted_count !== 1 ? 's' : ''}; ${errMsgs.length} skipped.`,
                    details: errMsgs.slice(0, 5),
                });
            } else if (errMsgs.length > 0) {
                setActionBanner({
                    tone: 'error',
                    message: errMsgs[0],
                    details: errMsgs.slice(1, 5),
                });
            } else {
                setActionBanner({
                    tone: 'success',
                    message: `Deleted ${data.deleted_count} draft transaction${data.deleted_count !== 1 ? 's' : ''}.`,
                });
            }
            setDeleteConfirmOpen(false);
            setCheckedRowIds(new Set());
            if (data.deleted_count > 0) {
                router.reload();
            }
        } catch (err) {
            setActionBanner({
                tone: 'error',
                message: err instanceof Error ? err.message : 'Batch delete failed.',
            });
        } finally {
            setIsDeletingBatch(false);
        }
    }, [slug, checkedTransactions, isDeletingBatch]);

    const handleMatchPreview = useCallback(
        async (canonicalId: string, duplicateId: string): Promise<MatchPreviewResult> => {
            if (!slug) {
                throw new Error('Workspace context unavailable.');
            }
            setIsPreviewingMatch(true);
            try {
                const res = await fetch(workspacePath(slug, '/transactions/match/preview'), {
                    method: 'POST',
                    headers: getJsonHeaders(),
                    body: JSON.stringify({
                        canonical_transaction_id: canonicalId,
                        duplicate_transaction_id: duplicateId,
                    }),
                });
                if (!res.ok) {
                    const errBody = (await res.json().catch(() => null)) as { message?: string; error?: string } | null;
                    throw new Error(errBody?.message || errBody?.error || `Preview failed (${res.status})`);
                }
                const data = (await res.json()) as MatchPreviewResult;
                if (typeof data.can_merge !== 'boolean' || !data.canonical || !data.duplicate) {
                    throw new Error('Unexpected match preview response from the server.');
                }
                return data;
            } finally {
                setIsPreviewingMatch(false);
            }
        },
        [slug],
    );

    const handleMatchConfirm = useCallback(
        async (canonicalId: string, duplicateId: string, reason: string) => {
            if (!slug || isMergingMatch) return;
            setIsMergingMatch(true);
            setActionBanner(null);
            try {
                const idempotencyKey =
                    typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
                        ? crypto.randomUUID()
                        : `match-${Date.now()}-${Math.random().toString(36).slice(2)}`;
                const res = await fetch(workspacePath(slug, '/transactions/match'), {
                    method: 'POST',
                    headers: getJsonHeaders(),
                    body: JSON.stringify({
                        canonical_transaction_id: canonicalId,
                        duplicate_transaction_id: duplicateId,
                        reason,
                        idempotency_key: idempotencyKey,
                    }),
                });
                if (!res.ok) {
                    const errBody = (await res.json().catch(() => null)) as { message?: string; error?: string } | null;
                    setActionBanner({
                        tone: 'error',
                        message: errBody?.message || errBody?.error || `Match merge failed (${res.status}).`,
                    });
                    return;
                }
                const data = (await res.json().catch(() => null)) as { merged?: boolean } | null;
                if (data?.merged !== true) {
                    throw new Error('Unexpected match merge response from the server.');
                }
                setMatchPair(null);
                setCheckedRowIds(new Set());
                setActionBanner({
                    tone: 'success',
                    message: 'Matched and merged duplicate transaction.',
                });
                router.reload();
            } catch (err) {
                setActionBanner({
                    tone: 'error',
                    message: err instanceof Error ? err.message : 'Match merge failed.',
                });
            } finally {
                setIsMergingMatch(false);
            }
        },
        [slug, isMergingMatch],
    );

    const filterChips = useMemo<FilterChip[]>(() => {
        const chips: FilterChip[] = [];
        for (const t of typeFilter) {
            const label =
                t === 'pay_in' ? 'Pay In' : t === 'pay_out' ? 'Pay Out' : t === 'transfer' ? 'Transfer' : 'Journal';
            chips.push({ id: `type:${t}`, label: `Type: ${label}`, group: 'type' });
        }
        for (const s of statusFilter) {
            const label = s === 'draft' ? 'Unsettled' : s === 'posted' ? 'Posted' : 'Voided';
            chips.push({ id: `status:${s}`, label: `Status: ${label}`, group: 'status' });
        }
        for (const src of sourceFilter) chips.push({ id: `source:${src}`, label: `Source: ${src}`, group: 'source' });
        for (const m of matchedFilter) chips.push({ id: `matched:${m}`, label: `Match: ${m}`, group: 'matched' });
        if (parseScale8Strict(amountMin) !== null) {
            chips.push({ id: 'amount_min', label: `Min: ${amountMin.trim()}`, group: 'amount' });
        }
        if (parseScale8Strict(amountMax) !== null) {
            chips.push({ id: 'amount_max', label: `Max: ${amountMax.trim()}`, group: 'amount' });
        }
        for (const pid of partyFilter) {
            const p = partyOptions.find((x) => x.id === pid);
            chips.push({ id: `party:${pid}`, label: `Party: ${p?.label ?? pid}`, group: 'party' });
        }
        for (const did of departmentFilter) {
            const d = departmentOptions.find((x) => x.id === did);
            chips.push({ id: `dept:${did}`, label: `Dept: ${d?.label ?? did}`, group: 'department' });
        }
        for (const lid of locationFilter) {
            const l = locationOptions.find((x) => x.id === lid);
            chips.push({ id: `loc:${lid}`, label: `Loc: ${l?.label ?? lid}`, group: 'location' });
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
        partyOptions,
        departmentOptions,
        locationOptions,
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
                const data = (await res.json()) as { transactions: LedgerRowData[]; has_more: boolean };
                setExtraGroupRows((prev) => {
                    const existing = prev[accountId]?.transactions ?? [];
                    return {
                        ...prev,
                        [accountId]: {
                            transactions: [...existing, ...(data.transactions ?? [])],
                            has_more: Boolean(data.has_more),
                        },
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

    const handleDownloadCSV = useCallback(async () => {
        if (!slug || exportLoading) return;
        setExportLoading('csv');
        setActionBanner(null);
        try {
            const params = new URLSearchParams(buildQueryParams());
            params.delete('mode');
            params.delete('selected');
            const qs = params.toString();
            const url = `${workspacePath(slug, '/transactions/export.csv')}${qs ? `?${qs}` : ''}`;
            const res = await fetch(url, { credentials: 'same-origin' });
            if (!res.ok) {
                const errBody = (await res.json().catch(() => null)) as { message?: string; error?: string } | null;
                setActionBanner({
                    tone: 'error',
                    message: errBody?.message || errBody?.error || `CSV export failed (${res.status}).`,
                });
                return;
            }
            const blob = await res.blob();
            const filename = parseContentDispositionFilename(
                res.headers.get('Content-Disposition'),
                `transactions-${dateFrom}-to-${dateTo}.csv`,
            );
            triggerBlobDownload(blob, filename);
        } catch (err) {
            setActionBanner({
                tone: 'error',
                message: err instanceof Error ? err.message : 'CSV export failed.',
            });
        } finally {
            setExportLoading(null);
        }
    }, [slug, exportLoading, buildQueryParams, dateFrom, dateTo]);

    const handleDownloadFinancialPackage = useCallback(
        async (options: FinancialPackageOptions) => {
            if (!slug || exportLoading) return;
            setExportLoading('package');
            setActionBanner(null);
            try {
                const res = await fetch(workspacePath(slug, '/transactions/financial-package'), {
                    method: 'POST',
                    headers: { ...getJsonHeaders(), Accept: 'application/zip, application/json' },
                    body: JSON.stringify({
                        date_from: dateFrom,
                        date_to: dateTo,
                        ...options,
                    }),
                });
                if (!res.ok) {
                    const errBody = (await res.json().catch(() => null)) as { message?: string; error?: string } | null;
                    setActionBanner({
                        tone: 'error',
                        message:
                            errBody?.message || errBody?.error || `Financial package export failed (${res.status}).`,
                    });
                    return;
                }
                const contentType = res.headers.get('Content-Type') ?? '';
                const blob = await res.blob();
                const magic = new Uint8Array(await blob.slice(0, 2).arrayBuffer());
                if (!contentType.includes('application/zip') || magic[0] !== 0x50 || magic[1] !== 0x4b) {
                    throw new Error('Unexpected financial package response from the server.');
                }
                const filename = parseContentDispositionFilename(
                    res.headers.get('Content-Disposition'),
                    `financial-package-${dateFrom}-to-${dateTo}.zip`,
                );
                triggerBlobDownload(blob, filename);
                setFinancialPkgOpen(false);
            } catch (err) {
                setActionBanner({
                    tone: 'error',
                    message: err instanceof Error ? err.message : 'Financial package export failed.',
                });
            } finally {
                setExportLoading(null);
            }
        },
        [slug, exportLoading, dateFrom, dateTo],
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

            <div className="relative flex h-[calc(100vh-1rem)] flex-col overflow-hidden rounded-lg border border-slate-200 bg-white shadow-xs dark:border-slate-700 dark:bg-slate-900">
                <LedgerHeader
                    mode={pageMode}
                    onModeChange={handleModeChange}
                    canEdit={canEdit}
                    onMaximize={toggleAppSidebar}
                    isMaximized={appSidebarCollapsed}
                    panelOpen={panelOpen}
                    onTogglePanel={handleTogglePanel}
                />

                {pageMode === 'edit' && checkedTransactions.length > 0 && (
                    <BatchActionBar
                        selectedRows={checkedTransactions}
                        currency={currency}
                        closedThroughDate={closedThroughDate}
                        parties={parties}
                        accounts={accounts}
                        departments={departments}
                        locations={locations}
                        isApplying={isApplyingBatch}
                        isDeleting={isDeletingBatch}
                        onClear={() => setCheckedRowIds(new Set())}
                        onApply={handleBatchApply}
                        onDelete={() => setDeleteConfirmOpen(true)}
                        onMatch={(pair) => setMatchPair(pair)}
                    />
                )}

                {pageMode === 'edit' && checkedTransactions.length === 0 && pendingEditCount > 0 && (
                    <InlineEditBar
                        editCount={pendingEditCount}
                        isApplying={isApplyingBatch}
                        onCancel={() => setPendingEdits({})}
                        onApply={handleApplyInlineEdits}
                    />
                )}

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
                    onImportBankTransactions={canCreate ? () => setImportBankOpen(true) : undefined}
                    onImportJournalEntries={canCreate ? () => setImportJournalOpen(true) : undefined}
                    onDownloadCSV={() => void handleDownloadCSV()}
                    onDownloadFinancialPackage={() => setFinancialPkgOpen(true)}
                    exportLoading={exportLoading}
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

                {actionBanner && (
                    <div
                        data-testid="ledger-action-banner"
                        className={`flex items-start justify-between gap-3 border-b px-4 py-2 text-xs ${
                            actionBanner.tone === 'success'
                                ? 'border-emerald-200 bg-emerald-50 text-emerald-800 dark:border-emerald-800/50 dark:bg-emerald-950/40 dark:text-emerald-200'
                                : actionBanner.tone === 'warning'
                                  ? 'border-amber-200 bg-amber-50 text-amber-800 dark:border-amber-800/50 dark:bg-amber-950/40 dark:text-amber-200'
                                  : 'border-rose-200 bg-rose-50 text-rose-800 dark:border-rose-800/50 dark:bg-rose-950/40 dark:text-rose-200'
                        }`}
                    >
                        <div className="min-w-0">
                            <p className="font-medium">{actionBanner.message}</p>
                            {actionBanner.details && actionBanner.details.length > 0 && (
                                <ul className="mt-1 list-disc space-y-0.5 pl-4 text-[11px] opacity-90">
                                    {actionBanner.details.map((d, i) => (
                                        <li key={i}>{d}</li>
                                    ))}
                                </ul>
                            )}
                        </div>
                        <button
                            type="button"
                            onClick={() => setActionBanner(null)}
                            aria-label="Dismiss message"
                            className="shrink-0 cursor-pointer rounded p-0.5 opacity-70 hover:opacity-100"
                        >
                            <X className="h-3.5 w-3.5" />
                        </button>
                    </div>
                )}

                {pageMode === 'edit' && checkedTransactions.length === 0 && pendingEditCount === 0 && (
                    <div
                        data-testid="edit-mode-banner"
                        className="flex items-center justify-between border-b border-emerald-200 bg-emerald-50/70 px-4 py-1.5 text-xs text-emerald-900 dark:border-emerald-800/50 dark:bg-emerald-950/30 dark:text-emerald-200"
                    >
                        <span>
                            <strong>Edit mode</strong> — select rows for batch update, delete, or match, or edit Party,
                            Category, Department, and Location inline.
                        </span>
                        <button
                            type="button"
                            onClick={() => handleModeChange('view')}
                            className="cursor-pointer font-semibold underline"
                        >
                            Done
                        </button>
                    </div>
                )}

                {/* 3-Panel Body: COA Sidebar + Ledger Main Panel */}
                <div className="relative flex min-h-0 flex-1 overflow-hidden">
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
                                        totalCount={allAccountsTotalCount}
                                    />
                                </div>
                            </div>
                        </div>
                    )}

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
                                    editMode={pageMode === 'edit'}
                                    canPost={canPost}
                                    closedThroughDate={closedThroughDate}
                                    checkedRowIds={checkedRowIds}
                                    onToggleCheckRow={handleToggleCheckRow}
                                    onToggleCheckMany={handleToggleCheckMany}
                                    pendingEdits={pendingEdits}
                                    onInlineChange={handleInlineChange}
                                    pickerOptions={pickerOptions}
                                />
                            ) : (
                                <div className="overflow-x-auto">
                                    {!isMobile && (
                                        <LedgerColumnHeader
                                            showBalance
                                            editMode={pageMode === 'edit'}
                                            allChecked={
                                                singleAccountEditableIds.length > 0 &&
                                                singleAccountEditableIds.every((id) => checkedRowIds.has(id))
                                            }
                                            onToggleAll={() => handleToggleCheckMany(singleAccountEditableIds)}
                                        />
                                    )}
                                    {openingBalance !== null && (
                                        <div
                                            data-testid="opening-balance-row"
                                            className="flex items-center justify-between border-b border-slate-100 bg-slate-50/70 px-4 py-2 text-xs text-slate-600 dark:border-slate-800 dark:bg-slate-800/40 dark:text-slate-400"
                                        >
                                            <span className="font-medium">Opening Balance (before {dateFrom})</span>
                                            <span className="tabular-figures font-mono font-semibold text-slate-800 dark:text-slate-200">
                                                {formatMoney(openingBalance, currency)}
                                            </span>
                                        </div>
                                    )}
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
                                        serverRows.map((row) => {
                                            const lock = isRowLockedForEdit(row);
                                            return (
                                                <LedgerRow
                                                    key={row.line_id ?? `${selectedAccountId}-${row.id}`}
                                                    row={row}
                                                    currency={currency}
                                                    isSelected={selectedRowId === row.id}
                                                    showBalance
                                                    onClick={() => handleOpenRow(row.id)}
                                                    mobile={isMobile}
                                                    editMode={pageMode === 'edit'}
                                                    isChecked={checkedRowIds.has(row.id)}
                                                    onToggleCheck={
                                                        lock.locked ? undefined : () => handleToggleCheckRow(row.id)
                                                    }
                                                    isLocked={lock.locked}
                                                    lockReason={lock.reason}
                                                    pendingEdit={pendingEdits[`${row.id}::${selectedAccountId}`]}
                                                    onInlineChange={
                                                        lock.locked
                                                            ? undefined
                                                            : (patch) =>
                                                                  handleInlineChange(row.id, selectedAccountId, patch)
                                                    }
                                                    pickerOptions={pickerOptions}
                                                />
                                            );
                                        })
                                    )}
                                </div>
                            )}
                        </div>

                        {selectedAccount && (
                            <AccountSummaryCard
                                accountName={selectedAccount.name}
                                accountNumber={selectedAccount.account_number}
                                accountType={selectedAccount.account_type}
                                balance={accountBalances[selectedAccount.id]?.balance ?? '0.00'}
                                transactionCount={accountBalances[selectedAccount.id]?.count ?? serverRows.length}
                                currency={currency}
                            />
                        )}
                    </div>
                </div>
            </div>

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

            {canManageClose && slug && (
                <ManageCloseModal open={closeModalOpen} onClose={() => setCloseModalOpen(false)} />
            )}

            <ConfirmModal
                open={deleteConfirmOpen}
                title={`Delete ${checkedTransactions.length} draft transaction${checkedTransactions.length !== 1 ? 's' : ''}?`}
                subtitle="Only draft journals in open periods can be deleted"
                message="The selected draft transactions will be permanently removed from the ledger."
                confirmLabel={isDeletingBatch ? 'Deleting…' : 'Delete Drafts'}
                onConfirm={handleBatchDeleteConfirm}
                onCancel={() => {
                    if (!isDeletingBatch) setDeleteConfirmOpen(false);
                }}
                isLoading={isDeletingBatch}
                destructive
            />

            {matchPair && (
                <MatchConfirmModal
                    transactions={matchPair}
                    currency={currency}
                    isLoading={isMergingMatch}
                    isPreviewing={isPreviewingMatch}
                    onPreview={handleMatchPreview}
                    onConfirm={handleMatchConfirm}
                    onCancel={() => {
                        if (!isMergingMatch) setMatchPair(null);
                    }}
                />
            )}

            <FinancialPackageModal
                open={financialPkgOpen}
                onClose={() => setFinancialPkgOpen(false)}
                onDownload={(opts) => void handleDownloadFinancialPackage(opts)}
                loading={exportLoading === 'package'}
                dateFrom={dateFrom}
                dateTo={dateTo}
            />

            {slug && (
                <>
                    <ImportBankTransactionsModal
                        open={importBankOpen}
                        onClose={() => setImportBankOpen(false)}
                        slug={slug}
                        accounts={accounts}
                        canPost={canPost}
                        onImported={() => router.reload()}
                    />
                    <ImportJournalEntriesModal
                        open={importJournalOpen}
                        onClose={() => setImportJournalOpen(false)}
                        slug={slug}
                        currency={currency}
                        canPost={canPost}
                        onImported={() => router.reload()}
                    />
                </>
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
