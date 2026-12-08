import { Building2, Check, FolderInput, GitMerge, Loader2, MapPin, Trash2, X } from 'lucide-react';
import { useMemo, useState } from 'react';
import { Combobox, type ComboboxOption } from '@/components/ui/Combobox';
import { formatMoney } from '@/lib/money';
import type { AccountItem, DimensionItem, LedgerRowData, PartyItem } from '@/types/books';

type ThirdSlot = 'department' | 'location' | 'moveTo' | null;

export interface BatchUpdatePayload {
    party_id?: string | null;
    account_id?: string;
    department_id?: string | null;
    location_id?: string | null;
}

interface BatchActionBarProps {
    selectedRows: LedgerRowData[];
    currency: string;
    closedThroughDate?: string | null;
    parties: PartyItem[];
    accounts: AccountItem[];
    departments: DimensionItem[];
    locations: DimensionItem[];
    isApplying?: boolean;
    isDeleting?: boolean;
    onClear: () => void;
    onApply: (updates: BatchUpdatePayload) => void;
    onDelete: () => void;
    onMatch?: (pair: [LedgerRowData, LedgerRowData]) => void;
}

const SCALE_8 = 100_000_000n;

function parseDecimal8(raw: string | null | undefined): bigint {
    if (!raw) return 0n;
    const trimmed = raw.trim().replaceAll(',', '');
    if (!trimmed) return 0n;
    const neg = trimmed.startsWith('-');
    const clean = neg ? trimmed.slice(1) : trimmed;
    if (!/^\d+(\.\d+)?$/.test(clean)) return 0n;
    const [intPart, fracPart = ''] = clean.split('.');
    const padded = (fracPart + '00000000').slice(0, 8);
    const val = BigInt(intPart) * SCALE_8 + BigInt(padded);
    return neg ? -val : val;
}

function formatDecimal8(value: bigint): string {
    const neg = value < 0n;
    const abs = neg ? -value : value;
    const intPart = abs / SCALE_8;
    const fracPart = String(abs % SCALE_8)
        .padStart(8, '0')
        .replace(/0+$/, '');
    const frac = fracPart.length >= 2 ? fracPart : fracPart.padEnd(2, '0');
    return `${neg ? '-' : ''}${intPart.toString()}.${frac}`;
}

function rowAmount8(row: LedgerRowData): bigint {
    const fnTotal = parseDecimal8(row.functional_total_debit);
    if (fnTotal > 0n) return fnTotal;
    const d = parseDecimal8(row.debit);
    const c = parseDecimal8(row.credit);
    return d >= c ? d : c;
}

export default function BatchActionBar({
    selectedRows,
    currency,
    closedThroughDate,
    parties,
    accounts,
    departments,
    locations,
    isApplying = false,
    isDeleting = false,
    onClear,
    onApply,
    onDelete,
    onMatch,
}: BatchActionBarProps) {
    const [activeThirdSlot, setActiveThirdSlot] = useState<ThirdSlot>(null);
    const [partyOverride, setPartyOverride] = useState<string | null | undefined>(undefined);
    const [categoryOverride, setCategoryOverride] = useState<string | undefined>(undefined);
    const [moveToOverride, setMoveToOverride] = useState<string | undefined>(undefined);
    const [departmentOverride, setDepartmentOverride] = useState<string | null | undefined>(undefined);
    const [locationOverride, setLocationOverride] = useState<string | null | undefined>(undefined);

    const uniqueRows = useMemo(() => {
        const seen = new Set<string>();
        const out: LedgerRowData[] = [];
        for (const r of selectedRows) {
            if (!seen.has(r.id)) {
                seen.add(r.id);
                out.push(r);
            }
        }
        return out;
    }, [selectedRows]);

    const count = uniqueRows.length;

    const totalFormatted = useMemo(() => {
        let sum = 0n;
        for (const row of uniqueRows) {
            sum += rowAmount8(row);
        }
        return formatMoney(formatDecimal8(sum), currency);
    }, [uniqueRows, currency]);

    const preloaded = useMemo(() => {
        const uniqueParties = new Set(uniqueRows.map((r) => r.party_id).filter(Boolean));
        const uniqueCategories = new Set(uniqueRows.map((r) => r.category_account_id).filter(Boolean));
        const uniqueDepts = new Set(uniqueRows.map((r) => r.department_id).filter(Boolean));
        const uniqueLocs = new Set(uniqueRows.map((r) => r.location_id).filter(Boolean));

        return {
            partyId: uniqueParties.size === 1 ? ([...uniqueParties][0] ?? '') : '',
            partyMultiple: uniqueParties.size > 1,
            categoryId: uniqueCategories.size === 1 ? ([...uniqueCategories][0] ?? '') : '',
            categoryMultiple: uniqueCategories.size > 1,
            departmentId: uniqueDepts.size === 1 ? ([...uniqueDepts][0] ?? '') : '',
            departmentMultiple: uniqueDepts.size > 1,
            locationId: uniqueLocs.size === 1 ? ([...uniqueLocs][0] ?? '') : '',
            locationMultiple: uniqueLocs.size > 1,
        };
    }, [uniqueRows]);

    const partyOptions: ComboboxOption[] = useMemo(
        () => parties.map((p) => ({ value: p.id, label: p.name })),
        [parties],
    );
    const accountOptions: ComboboxOption[] = useMemo(
        () =>
            accounts.map((a) => ({
                value: a.id,
                label: a.account_number ? `${a.account_number} · ${a.name}` : a.name,
            })),
        [accounts],
    );
    const departmentOptions: ComboboxOption[] = useMemo(
        () => departments.map((d) => ({ value: d.id, label: d.name })),
        [departments],
    );
    const locationOptions: ComboboxOption[] = useMemo(
        () => locations.map((l) => ({ value: l.id, label: l.name })),
        [locations],
    );

    const hasPendingChanges =
        partyOverride !== undefined ||
        categoryOverride !== undefined ||
        moveToOverride !== undefined ||
        departmentOverride !== undefined ||
        locationOverride !== undefined;

    const deleteState = useMemo(() => {
        const closedRows = uniqueRows.filter((r) => closedThroughDate && r.entry_date <= closedThroughDate);
        if (closedRows.length > 0) {
            return { allowed: false, reason: 'Cannot delete journals in a closed period' };
        }
        const nonDraftRows = uniqueRows.filter((r) => r.status !== 'draft');
        if (nonDraftRows.length > 0) {
            return {
                allowed: false,
                reason: 'Only draft journals can be deleted (posted/void journals are immutable)',
            };
        }
        return { allowed: count > 0, reason: 'Delete selected draft journals' };
    }, [uniqueRows, closedThroughDate, count]);

    const matchState = useMemo(() => {
        if (count !== 2 || !onMatch) return { allowed: false, reason: 'Select exactly 2 transactions to match' };
        const [a, b] = uniqueRows;
        if (!a || !b) return { allowed: false, reason: '' };
        if (a.status === 'void' || a.status === 'voided' || b.status === 'void' || b.status === 'voided') {
            return { allowed: false, reason: 'Voided journals cannot be matched' };
        }
        if (closedThroughDate && (a.entry_date <= closedThroughDate || b.entry_date <= closedThroughDate)) {
            return { allowed: false, reason: 'Cannot match journals in a closed period' };
        }
        if (a.transaction_type === 'transfer' || b.transaction_type === 'transfer') {
            return { allowed: false, reason: 'Transfers must remain separate accounting events' };
        }
        if (a.transaction_type !== b.transaction_type) {
            return { allowed: false, reason: 'Both transactions must have the same transaction type' };
        }
        if (rowAmount8(a) !== rowAmount8(b)) {
            return { allowed: false, reason: 'Transaction amounts must match exactly' };
        }
        return { allowed: true, reason: 'Match duplicate journals' };
    }, [count, uniqueRows, closedThroughDate, onMatch]);

    const handleApply = () => {
        const payload: BatchUpdatePayload = {};
        if (partyOverride !== undefined) payload.party_id = partyOverride;
        if (moveToOverride) payload.account_id = moveToOverride;
        else if (categoryOverride) payload.account_id = categoryOverride;
        if (departmentOverride !== undefined) payload.department_id = departmentOverride;
        if (locationOverride !== undefined) payload.location_id = locationOverride;
        onApply(payload);
    };

    const toggleThirdSlot = (slot: ThirdSlot) => {
        setActiveThirdSlot((prev) => (prev === slot ? null : slot));
    };

    const iconBtnClass = (slot: ThirdSlot) =>
        `cursor-pointer rounded-md p-1.5 transition-colors ${
            activeThirdSlot === slot
                ? 'bg-teal-50 text-[var(--color-app-header-teal)] dark:bg-teal-950/50 dark:text-teal-300'
                : 'text-slate-400 hover:bg-slate-100 hover:text-slate-700 dark:hover:bg-slate-700 dark:hover:text-white'
        }`;

    return (
        <div
            data-testid="batch-action-bar"
            className="absolute inset-x-0 top-0 z-30 flex flex-wrap items-center gap-2 border-b border-slate-200 bg-white px-4 py-2 shadow-sm dark:border-slate-700 dark:bg-slate-800"
        >
            {/* Close + count + exact total */}
            <div className="flex shrink-0 items-center gap-2">
                <button
                    type="button"
                    onClick={onClear}
                    title="Clear selection"
                    data-testid="batch-clear"
                    className="flex h-7 w-7 cursor-pointer items-center justify-center rounded-full bg-rose-50 text-rose-500 transition-colors hover:bg-rose-100 dark:bg-rose-950/40 dark:text-rose-400 dark:hover:bg-rose-900/50"
                >
                    <X className="h-3.5 w-3.5" />
                </button>
                <span
                    data-testid="batch-count"
                    className="text-xs font-semibold whitespace-nowrap text-slate-900 dark:text-white"
                >
                    {count} selected
                </span>
                <span className="tabular-figures hidden rounded-md bg-slate-100 px-2 py-0.5 font-mono text-[11px] font-medium text-slate-600 sm:inline-block dark:bg-slate-700 dark:text-slate-300">
                    {totalFormatted}
                </span>
            </div>

            {/* Pickers: Party + Category + optional 3rd slot */}
            <div className="flex min-w-0 flex-1 flex-wrap items-center gap-2">
                <div className="w-40 min-w-[130px] sm:w-44">
                    <Combobox
                        options={partyOptions}
                        value={partyOverride === undefined ? preloaded.partyId : (partyOverride ?? '')}
                        onChange={(val) => setPartyOverride(val ? val : null)}
                        placeholder={
                            partyOverride === undefined && preloaded.partyMultiple ? 'Multiple parties' : 'Party…'
                        }
                        searchPlaceholder="Find party…"
                        ariaLabel="Batch party override"
                        allowClear
                        triggerClassName="h-8 text-xs"
                    />
                </div>

                <div className="w-44 min-w-[140px] sm:w-48">
                    <Combobox
                        options={accountOptions}
                        value={categoryOverride ?? preloaded.categoryId}
                        onChange={(val) => setCategoryOverride(val || undefined)}
                        placeholder={
                            categoryOverride === undefined && preloaded.categoryMultiple
                                ? 'Multiple categories'
                                : 'Category…'
                        }
                        searchPlaceholder="Find category…"
                        ariaLabel="Batch category override"
                        triggerClassName="h-8 text-xs"
                    />
                </div>

                {activeThirdSlot === 'department' && (
                    <div className="w-36 sm:w-40">
                        <Combobox
                            options={departmentOptions}
                            value={
                                departmentOverride === undefined ? preloaded.departmentId : (departmentOverride ?? '')
                            }
                            onChange={(val) => setDepartmentOverride(val ? val : null)}
                            placeholder={
                                departmentOverride === undefined && preloaded.departmentMultiple
                                    ? 'Multiple depts'
                                    : 'Department…'
                            }
                            searchPlaceholder="Find department…"
                            ariaLabel="Batch department override"
                            allowClear
                            triggerClassName="h-8 text-xs"
                        />
                    </div>
                )}

                {activeThirdSlot === 'location' && (
                    <div className="w-36 sm:w-40">
                        <Combobox
                            options={locationOptions}
                            value={locationOverride === undefined ? preloaded.locationId : (locationOverride ?? '')}
                            onChange={(val) => setLocationOverride(val ? val : null)}
                            placeholder={
                                locationOverride === undefined && preloaded.locationMultiple
                                    ? 'Multiple locations'
                                    : 'Location…'
                            }
                            searchPlaceholder="Find location…"
                            ariaLabel="Batch location override"
                            allowClear
                            triggerClassName="h-8 text-xs"
                        />
                    </div>
                )}

                {activeThirdSlot === 'moveTo' && (
                    <div className="w-44 sm:w-48">
                        <Combobox
                            options={accountOptions}
                            value={moveToOverride ?? ''}
                            onChange={(val) => setMoveToOverride(val || undefined)}
                            placeholder="Move to account…"
                            searchPlaceholder="Find account…"
                            ariaLabel="Batch move-to account"
                            allowClear
                            triggerClassName="h-8 text-xs"
                        />
                    </div>
                )}
            </div>

            {/* Slot toggles + Match + Delete + Apply */}
            <div className="flex shrink-0 items-center gap-1">
                <button
                    type="button"
                    className={iconBtnClass('department')}
                    title="Set Department"
                    data-testid="batch-slot-department"
                    onClick={() => toggleThirdSlot('department')}
                >
                    <Building2 className="h-4 w-4" />
                </button>
                <button
                    type="button"
                    className={iconBtnClass('location')}
                    title="Set Location"
                    data-testid="batch-slot-location"
                    onClick={() => toggleThirdSlot('location')}
                >
                    <MapPin className="h-4 w-4" />
                </button>
                <button
                    type="button"
                    className={iconBtnClass('moveTo')}
                    title="Move to Account"
                    data-testid="batch-slot-moveto"
                    onClick={() => toggleThirdSlot('moveTo')}
                >
                    <FolderInput className="h-4 w-4" />
                </button>

                <div className="mx-1 h-4 w-px bg-slate-200 dark:bg-slate-700" />

                {onMatch && (
                    <button
                        type="button"
                        disabled={!matchState.allowed}
                        title={matchState.reason}
                        data-testid="batch-match-btn"
                        onClick={() => {
                            if (matchState.allowed && uniqueRows[0] && uniqueRows[1]) {
                                onMatch([uniqueRows[0], uniqueRows[1]]);
                            }
                        }}
                        className="flex cursor-pointer items-center gap-1 rounded-md px-2 py-1.5 text-xs font-medium text-slate-700 transition-colors hover:bg-slate-100 disabled:cursor-not-allowed disabled:opacity-40 dark:text-slate-200 dark:hover:bg-slate-700"
                    >
                        <GitMerge className="h-3.5 w-3.5" />
                        <span className="hidden lg:inline">Match</span>
                    </button>
                )}

                <button
                    type="button"
                    disabled={!deleteState.allowed || isDeleting}
                    title={deleteState.reason}
                    data-testid="batch-delete-btn"
                    onClick={onDelete}
                    className="cursor-pointer rounded-md p-1.5 text-rose-500 transition-colors hover:bg-rose-50 disabled:cursor-not-allowed disabled:opacity-40 dark:text-rose-400 dark:hover:bg-rose-950/40"
                >
                    {isDeleting ? <Loader2 className="h-4 w-4 animate-spin" /> : <Trash2 className="h-4 w-4" />}
                </button>

                <button
                    type="button"
                    disabled={!hasPendingChanges || isApplying}
                    data-testid="batch-apply-btn"
                    onClick={handleApply}
                    className="ml-1 flex cursor-pointer items-center gap-1.5 rounded-full bg-[var(--color-app-header-teal)] px-3.5 py-1.5 text-xs font-semibold whitespace-nowrap text-white shadow-xs transition-opacity hover:opacity-95 disabled:cursor-not-allowed disabled:opacity-45"
                >
                    {isApplying ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Check className="h-3.5 w-3.5" />}
                    Apply
                </button>
            </div>
        </div>
    );
}
