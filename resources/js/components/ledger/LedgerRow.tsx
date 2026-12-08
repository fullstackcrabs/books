import { ChevronRight, Lock } from 'lucide-react';
import { Combobox, type ComboboxOption } from '@/components/ui/Combobox';
import { formatMoney } from '@/lib/money';
import type { LedgerRowData } from '@/types/books';

export const LEDGER_GRID_COLS = '4px 52px minmax(112px, 1fr) 28px 96px 82px 68px 88px 88px 96px 20px';
export const LEDGER_GRID_COLS_NO_BALANCE = '4px 54px minmax(120px, 1fr) 30px 114px 92px 74px 90px 90px 22px';
export const LEDGER_GRID_COLS_EDIT = '32px 54px minmax(188px, 1fr) 28px 160px 130px 130px 92px 92px 100px 24px';
export const LEDGER_GRID_COLS_EDIT_NO_BALANCE = '32px 54px minmax(196px, 1fr) 28px 160px 130px 130px 92px 92px 24px';
export const LEDGER_GRID_MIN_WIDTH = 734;
export const LEDGER_GRID_MIN_WIDTH_NO_BALANCE = 690;
export const LEDGER_GRID_MIN_WIDTH_EDIT = 1054;
export const LEDGER_GRID_MIN_WIDTH_EDIT_NO_BALANCE = 960;

export interface InlineRowEdit {
    party_id?: string | null;
    account_id?: string;
    department_id?: string | null;
    location_id?: string | null;
    line_account_id?: string | null;
}

export interface LedgerInlinePickerOptions {
    partyOptions: ComboboxOption[];
    categoryOptions: ComboboxOption[];
    departmentOptions: ComboboxOption[];
    locationOptions: ComboboxOption[];
}

interface LedgerRowProps {
    row: LedgerRowData;
    currency: string;
    isSelected?: boolean;
    showBalance?: boolean;
    onClick: () => void;
    mobile?: boolean;
    editMode?: boolean;
    isChecked?: boolean;
    onToggleCheck?: () => void;
    isLocked?: boolean;
    lockReason?: string;
    pendingEdit?: InlineRowEdit;
    onInlineChange?: (patch: Partial<InlineRowEdit>) => void;
    pickerOptions?: LedgerInlinePickerOptions;
}

function getStatusColor(status: string): string {
    switch (status) {
        case 'posted':
            return 'bg-emerald-500';
        case 'draft':
            return 'bg-amber-400';
        case 'void':
        case 'voided':
            return 'bg-rose-400';
        default:
            return 'bg-slate-300';
    }
}

function getInitials(name: string | null | undefined): string {
    if (!name) return '?';
    const parts = name
        .trim()
        .split(/\s+/)
        .map((w) => w.replace(/^[^A-Za-z0-9]+/, ''))
        .filter(Boolean);
    if (parts.length === 0) return '?';
    if (parts.length === 1) return parts[0].slice(0, 2).toUpperCase();
    return `${parts[0][0] ?? ''}${parts[parts.length - 1][0] ?? ''}`.toUpperCase();
}

function formatShortDate(iso: string): string {
    const parts = iso.split('-');
    if (parts.length !== 3) return iso;
    const months = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
    const m = Number(parts[1]) - 1;
    const d = Number(parts[2]);
    return `${months[m] ?? parts[1]} ${d}`;
}

function formatSourceShort(
    source: string | null | undefined,
    creatorName: string | null | undefined,
    creatorInitials?: string | null,
): {
    label: string;
    title: string;
    bg: string;
} {
    switch (source) {
        case 'import':
            return {
                label: 'IM',
                title: 'Imported',
                bg: 'bg-sky-100 text-sky-700 dark:bg-sky-900/50 dark:text-sky-300',
            };
        case 'reconciliation':
            return {
                label: 'RC',
                title: 'Reconciliation',
                bg: 'bg-violet-100 text-violet-700 dark:bg-violet-900/50 dark:text-violet-300',
            };
        case 'invoice':
            return {
                label: 'IN',
                title: 'Invoice',
                bg: 'bg-emerald-100 text-emerald-700 dark:bg-emerald-900/50 dark:text-emerald-300',
            };
        case 'bill':
            return {
                label: 'BL',
                title: 'Bill',
                bg: 'bg-amber-100 text-amber-700 dark:bg-amber-900/50 dark:text-amber-300',
            };
        case 'system':
            return {
                label: 'SY',
                title: 'System',
                bg: 'bg-slate-200 text-slate-700 dark:bg-slate-700 dark:text-slate-300',
            };
        default:
            return {
                label: creatorInitials || (creatorName ? getInitials(creatorName) : 'MN'),
                title: creatorName ? `Manual · ${creatorName}` : 'Manual',
                bg: 'bg-slate-100 text-slate-600 dark:bg-slate-800 dark:text-slate-300',
            };
    }
}

function isPositiveAmount(val: string | null | undefined): boolean {
    if (!val) return false;
    const trimmed = val.trim();
    return trimmed !== '' && trimmed !== '0' && trimmed !== '0.00' && !/^0+(\.0+)?$/.test(trimmed);
}

export function LedgerColumnHeader({
    showBalance = false,
    editMode = false,
    allChecked = false,
    onToggleAll,
}: {
    showBalance?: boolean;
    editMode?: boolean;
    allChecked?: boolean;
    onToggleAll?: () => void;
}) {
    const cols = editMode
        ? showBalance
            ? LEDGER_GRID_COLS_EDIT
            : LEDGER_GRID_COLS_EDIT_NO_BALANCE
        : showBalance
          ? LEDGER_GRID_COLS
          : LEDGER_GRID_COLS_NO_BALANCE;
    const minW = editMode
        ? showBalance
            ? LEDGER_GRID_MIN_WIDTH_EDIT
            : LEDGER_GRID_MIN_WIDTH_EDIT_NO_BALANCE
        : showBalance
          ? LEDGER_GRID_MIN_WIDTH
          : LEDGER_GRID_MIN_WIDTH_NO_BALANCE;

    return (
        <div
            style={{ gridTemplateColumns: cols, minWidth: `${minW}px` }}
            className="grid items-center border-b border-slate-200 bg-slate-50/90 py-2 text-[10px] font-semibold tracking-wider text-slate-500 uppercase dark:border-slate-700 dark:bg-slate-800/80 dark:text-slate-400"
        >
            <div className="flex items-center justify-center">
                {editMode && onToggleAll && (
                    <input
                        type="checkbox"
                        checked={allChecked}
                        onChange={onToggleAll}
                        aria-label="Select all visible rows"
                        className="h-3.5 w-3.5 cursor-pointer rounded border-slate-300 accent-[var(--color-app-header-teal)]"
                    />
                )}
            </div>
            <div className="px-2">Date</div>
            <div className="px-2">Party</div>
            <div className="px-1 text-center">Src</div>
            <div className="px-2">Category</div>
            <div className="px-2">Department</div>
            <div className="px-2">Location</div>
            <div className="px-2 text-right">Debit</div>
            <div className="px-2 text-right">Credit</div>
            {showBalance && <div className="px-2 text-right">Balance</div>}
            <div />
        </div>
    );
}

export default function LedgerRow({
    row,
    currency,
    isSelected = false,
    showBalance = false,
    onClick,
    mobile = false,
    editMode = false,
    isChecked = false,
    onToggleCheck,
    isLocked = false,
    lockReason,
    pendingEdit,
    onInlineChange,
    pickerOptions,
}: LedgerRowProps) {
    const displayParty = row.party_name || 'Unknown Party';
    const srcBadge = formatSourceShort(row.source, row.created_by_name, row.created_by_initials);
    const hasDebit = isPositiveAmount(row.debit);
    const hasCredit = isPositiveAmount(row.credit);
    const hasForeignDebit = isPositiveAmount(row.foreign_debit);
    const hasForeignCredit = isPositiveAmount(row.foreign_credit);
    // Debit, credit, and running_balance are always in workspace functional currency so they tie to running balance.
    const functionalCurrency = currency;
    const isForeignCurrency = Boolean(row.currency_code && row.currency_code !== currency);

    const hasInlineEdits =
        pendingEdit !== undefined &&
        (pendingEdit.party_id !== undefined ||
            pendingEdit.account_id !== undefined ||
            pendingEdit.department_id !== undefined ||
            pendingEdit.location_id !== undefined);

    if (mobile) {
        return (
            <div
                data-testid={`ledger-row-${row.id}`}
                className={`flex w-full items-start gap-2 border-b border-slate-100 px-3 py-2.5 transition-colors dark:border-slate-800 ${
                    isChecked || isSelected
                        ? 'bg-emerald-50/70 dark:bg-emerald-950/30'
                        : 'bg-white hover:bg-slate-50 dark:bg-slate-900 dark:hover:bg-slate-800/60'
                }`}
            >
                {editMode &&
                    (isLocked ? (
                        <span
                            title={lockReason || 'Locked'}
                            className="mt-1.5 flex h-4 w-4 shrink-0 items-center justify-center text-slate-400"
                        >
                            <Lock className="h-3.5 w-3.5" />
                        </span>
                    ) : (
                        onToggleCheck && (
                            <input
                                type="checkbox"
                                checked={isChecked}
                                onChange={onToggleCheck}
                                aria-label={`Select ${displayParty}`}
                                className="mt-1.5 h-4 w-4 shrink-0 cursor-pointer rounded border-slate-300 accent-[var(--color-app-header-teal)]"
                            />
                        )
                    ))}
                <button
                    type="button"
                    onClick={onClick}
                    className="flex min-w-0 flex-1 cursor-pointer items-start gap-2.5 text-left"
                >
                    <span className={`mt-1 h-9 w-1 shrink-0 rounded-full ${getStatusColor(row.status)}`} />
                    <div className="min-w-0 flex-1">
                        <div className="flex items-center justify-between gap-2">
                            <span className="truncate text-xs font-semibold text-slate-900 dark:text-slate-100">
                                {displayParty}
                            </span>
                            <div className="tabular-figures flex shrink-0 flex-col items-end font-mono text-xs font-semibold text-slate-900 dark:text-slate-100">
                                {hasDebit && hasCredit ? (
                                    <>
                                        <span>Dr {formatMoney(row.debit, functionalCurrency)}</span>
                                        <span className="text-[11px] font-medium text-slate-600 dark:text-slate-400">
                                            Cr {formatMoney(row.credit, functionalCurrency)}
                                        </span>
                                    </>
                                ) : hasDebit ? (
                                    <>
                                        <span>{formatMoney(row.debit, functionalCurrency)}</span>
                                        {isForeignCurrency && hasForeignDebit && (
                                            <span className="text-[10px] font-normal text-slate-400 dark:text-slate-500">
                                                {formatMoney(row.foreign_debit!, row.currency_code)} {row.currency_code}
                                            </span>
                                        )}
                                    </>
                                ) : hasCredit ? (
                                    <>
                                        <span>{formatMoney(row.credit, functionalCurrency)}</span>
                                        {isForeignCurrency && hasForeignCredit && (
                                            <span className="text-[10px] font-normal text-slate-400 dark:text-slate-500">
                                                {formatMoney(row.foreign_credit!, row.currency_code)}{' '}
                                                {row.currency_code}
                                            </span>
                                        )}
                                    </>
                                ) : (
                                    <span>{formatMoney(row.functional_total_debit ?? '0.00', functionalCurrency)}</span>
                                )}
                            </div>
                        </div>
                        {row.description && (
                            <p className="mt-0.5 truncate text-[11px] text-slate-500 dark:text-slate-400">
                                {row.description}
                            </p>
                        )}
                        <div className="mt-1 flex flex-wrap items-center gap-1.5 text-[10px] text-slate-400">
                            <span>{formatShortDate(row.entry_date)}</span>
                            {isForeignCurrency && (
                                <span className="rounded bg-indigo-50 px-1 py-0.5 font-mono text-[9px] font-semibold text-indigo-600 dark:bg-indigo-950/60 dark:text-indigo-300">
                                    {row.currency_code}
                                </span>
                            )}
                            {row.category_name && (
                                <span className="rounded bg-slate-100 px-1.5 py-0.5 text-slate-600 dark:bg-slate-800 dark:text-slate-300">
                                    {row.category_name}
                                </span>
                            )}
                            {row.department_name && <span>· {row.department_name}</span>}
                            {row.location_name && <span>· {row.location_name}</span>}
                        </div>
                    </div>
                    <ChevronRight className="mt-1 h-4 w-4 shrink-0 text-slate-300" />
                </button>
            </div>
        );
    }

    const cols = editMode
        ? showBalance
            ? LEDGER_GRID_COLS_EDIT
            : LEDGER_GRID_COLS_EDIT_NO_BALANCE
        : showBalance
          ? LEDGER_GRID_COLS
          : LEDGER_GRID_COLS_NO_BALANCE;
    const minW = editMode
        ? showBalance
            ? LEDGER_GRID_MIN_WIDTH_EDIT
            : LEDGER_GRID_MIN_WIDTH_EDIT_NO_BALANCE
        : showBalance
          ? LEDGER_GRID_MIN_WIDTH
          : LEDGER_GRID_MIN_WIDTH_NO_BALANCE;

    const canInlineEditRow = editMode && !isLocked && Boolean(onInlineChange) && Boolean(pickerOptions);
    const effectivePartyId =
        pendingEdit && pendingEdit.party_id !== undefined ? (pendingEdit.party_id ?? '') : (row.party_id ?? '');
    const effectiveCategoryId =
        pendingEdit && pendingEdit.account_id !== undefined ? pendingEdit.account_id : (row.category_account_id ?? '');
    const effectiveDeptId =
        pendingEdit && pendingEdit.department_id !== undefined
            ? (pendingEdit.department_id ?? '')
            : (row.department_id ?? '');
    const effectiveLocationId =
        pendingEdit && pendingEdit.location_id !== undefined
            ? (pendingEdit.location_id ?? '')
            : (row.location_id ?? '');

    return (
        <div
            role={editMode ? undefined : 'button'}
            tabIndex={editMode ? undefined : 0}
            onClick={editMode ? undefined : onClick}
            onKeyDown={
                editMode
                    ? undefined
                    : (e) => {
                          if (e.key === 'Enter' || e.key === ' ') {
                              e.preventDefault();
                              onClick();
                          }
                      }
            }
            data-testid={`ledger-row-${row.id}`}
            style={{ gridTemplateColumns: cols, minWidth: `${minW}px` }}
            className={`group grid items-center border-b border-slate-100 text-xs transition-colors dark:border-slate-800 ${
                editMode ? '' : 'cursor-pointer'
            } ${
                isChecked
                    ? 'bg-teal-50/70 dark:bg-teal-950/35'
                    : hasInlineEdits
                      ? 'bg-amber-50/60 dark:bg-amber-950/25'
                      : isSelected
                        ? 'bg-emerald-50/70 dark:bg-emerald-950/30'
                        : 'bg-white hover:bg-slate-50/90 dark:bg-slate-900 dark:hover:bg-slate-800/60'
            } ${row.status === 'void' || row.status === 'voided' ? 'opacity-60' : ''}`}
        >
            {/* 1. Status bar or Checkbox + status bar */}
            {editMode ? (
                <div className="flex h-full items-center gap-1.5">
                    <span className={`h-full w-1 shrink-0 ${getStatusColor(row.status)}`} title={row.status} />
                    {isLocked ? (
                        <span
                            title={lockReason || 'Locked'}
                            className="flex items-center justify-center text-slate-400"
                        >
                            <Lock className="h-3 w-3" />
                        </span>
                    ) : (
                        <input
                            type="checkbox"
                            checked={isChecked}
                            onChange={() => onToggleCheck?.()}
                            aria-label={`Select ${displayParty}`}
                            data-testid={`ledger-check-${row.id}`}
                            className="h-3.5 w-3.5 cursor-pointer rounded border-slate-300 accent-[var(--color-app-header-teal)]"
                        />
                    )}
                </div>
            ) : (
                <div className={`h-full w-1 ${getStatusColor(row.status)}`} title={row.status} />
            )}

            {/* 2. Date */}
            <div className="tabular-figures px-2 py-2.5 text-[11px] font-medium whitespace-nowrap text-slate-600 dark:text-slate-400">
                {formatShortDate(row.entry_date)}
            </div>

            {/* 3. Party + Description */}
            <div className="min-w-0 px-1.5 py-1.5">
                {canInlineEditRow && pickerOptions ? (
                    <div className={pendingEdit?.party_id !== undefined ? 'rounded ring-1 ring-amber-400' : ''}>
                        <Combobox
                            options={pickerOptions.partyOptions}
                            value={effectivePartyId}
                            onChange={(val) => onInlineChange?.({ party_id: val ? val : null })}
                            placeholder="Unknown Party"
                            searchPlaceholder="Find party…"
                            ariaLabel={`Ledger entry ${row.entry_date} party`}
                            allowClear
                            triggerClassName="h-7 px-2 text-[11px]"
                        />
                        {row.description && (
                            <div className="mt-0.5 truncate px-1 text-[10px] text-slate-400 dark:text-slate-500">
                                {row.description}
                            </div>
                        )}
                    </div>
                ) : (
                    <div className="flex min-w-0 items-center gap-2 px-0.5">
                        <span className="flex h-6 w-6 shrink-0 items-center justify-center rounded-full bg-slate-100 text-[10px] font-semibold text-slate-600 dark:bg-slate-800 dark:text-slate-300">
                            {getInitials(displayParty)}
                        </span>
                        <div className="min-w-0 flex-1">
                            <div className="truncate font-medium text-slate-900 dark:text-slate-100">
                                {displayParty}
                            </div>
                            {row.description && (
                                <div className="truncate text-[11px] text-slate-400 dark:text-slate-500">
                                    {row.description}
                                </div>
                            )}
                        </div>
                    </div>
                )}
            </div>

            {/* 4. Source / Creator */}
            <div className="flex justify-center px-1">
                <span
                    title={srcBadge.title}
                    className={`flex h-5 w-5 items-center justify-center rounded-full text-[9px] font-semibold ${srcBadge.bg}`}
                >
                    {srcBadge.label}
                </span>
            </div>

            {/* 5. Category */}
            <div className="min-w-0 px-1.5">
                {canInlineEditRow && pickerOptions && row.line_count <= 2 && row.category_account_id ? (
                    <div className={pendingEdit?.account_id !== undefined ? 'rounded ring-1 ring-amber-400' : ''}>
                        <Combobox
                            options={pickerOptions.categoryOptions}
                            value={effectiveCategoryId}
                            onChange={(val) => {
                                if (val) onInlineChange?.({ account_id: val });
                            }}
                            placeholder={row.category_name || 'Category…'}
                            searchPlaceholder="Find category…"
                            ariaLabel={`Ledger entry ${row.entry_date} category`}
                            triggerClassName="h-7 px-2 text-[11px]"
                        />
                    </div>
                ) : row.category_name ? (
                    <span
                        title={
                            canInlineEditRow && row.line_count > 2
                                ? 'Split journal — open detail page to edit individual lines'
                                : row.category_name
                        }
                        className="inline-block max-w-full truncate rounded-md bg-slate-100 px-2 py-0.5 text-[11px] font-medium text-slate-700 dark:bg-slate-800 dark:text-slate-300"
                    >
                        {row.category_name}
                    </span>
                ) : (
                    <span className="text-[11px] text-slate-300 dark:text-slate-600">—</span>
                )}
            </div>

            {/* 6. Department */}
            <div className="min-w-0 px-1.5 text-[11px] text-slate-600 dark:text-slate-400">
                {canInlineEditRow && pickerOptions ? (
                    <div className={pendingEdit?.department_id !== undefined ? 'rounded ring-1 ring-amber-400' : ''}>
                        <Combobox
                            options={pickerOptions.departmentOptions}
                            value={effectiveDeptId}
                            onChange={(val) => onInlineChange?.({ department_id: val ? val : null })}
                            placeholder="—"
                            searchPlaceholder="Department…"
                            ariaLabel={`Ledger entry ${row.entry_date} department`}
                            allowClear
                            triggerClassName="h-7 px-1.5 text-[11px]"
                        />
                    </div>
                ) : (
                    <span className="block truncate">
                        {row.department_name || <span className="text-slate-300 dark:text-slate-600">—</span>}
                    </span>
                )}
            </div>

            {/* 7. Location */}
            <div className="min-w-0 px-1.5 text-[11px] text-slate-600 dark:text-slate-400">
                {canInlineEditRow && pickerOptions ? (
                    <div className={pendingEdit?.location_id !== undefined ? 'rounded ring-1 ring-amber-400' : ''}>
                        <Combobox
                            options={pickerOptions.locationOptions}
                            value={effectiveLocationId}
                            onChange={(val) => onInlineChange?.({ location_id: val ? val : null })}
                            placeholder="—"
                            searchPlaceholder="Location…"
                            ariaLabel={`Ledger entry ${row.entry_date} location`}
                            allowClear
                            triggerClassName="h-7 px-1.5 text-[11px]"
                        />
                    </div>
                ) : (
                    <span className="block truncate">
                        {row.location_name || <span className="text-slate-300 dark:text-slate-600">—</span>}
                    </span>
                )}
            </div>

            {/* 8. Debit */}
            <div className="tabular-figures min-w-0 overflow-hidden px-1.5 text-right font-mono text-[11px] font-medium whitespace-nowrap text-slate-800 dark:text-slate-200">
                {hasDebit && (
                    <div className="truncate" title={formatMoney(row.debit, functionalCurrency)}>
                        {formatMoney(row.debit, functionalCurrency)}
                    </div>
                )}
                {isForeignCurrency && hasForeignDebit && (
                    <div
                        className="truncate text-[9px] leading-tight font-normal tracking-tight text-slate-400 dark:text-slate-500"
                        title={`${formatMoney(row.foreign_debit!, row.currency_code)} ${row.currency_code}`}
                    >
                        {formatMoney(row.foreign_debit!, row.currency_code)} {row.currency_code}
                    </div>
                )}
            </div>

            {/* 9. Credit */}
            <div className="tabular-figures min-w-0 overflow-hidden px-1.5 text-right font-mono text-[11px] font-medium whitespace-nowrap text-slate-800 dark:text-slate-200">
                {hasCredit && (
                    <div className="truncate" title={formatMoney(row.credit, functionalCurrency)}>
                        {formatMoney(row.credit, functionalCurrency)}
                    </div>
                )}
                {isForeignCurrency && hasForeignCredit && (
                    <div
                        className="truncate text-[9px] leading-tight font-normal tracking-tight text-slate-400 dark:text-slate-500"
                        title={`${formatMoney(row.foreign_credit!, row.currency_code)} ${row.currency_code}`}
                    >
                        {formatMoney(row.foreign_credit!, row.currency_code)} {row.currency_code}
                    </div>
                )}
            </div>

            {/* 10. Running Balance (single-account view) */}
            {showBalance && (
                <div
                    className={`tabular-figures px-2 text-right font-mono text-[11px] font-semibold whitespace-nowrap ${
                        row.running_balance?.startsWith('-')
                            ? 'text-rose-600 dark:text-rose-400'
                            : 'text-slate-900 dark:text-slate-100'
                    }`}
                >
                    {row.running_balance ? formatMoney(row.running_balance, functionalCurrency) : ''}
                </div>
            )}

            {/* 11. Chevron (opens detail view even in Edit mode) */}
            <div className="flex justify-center">
                {editMode ? (
                    <button
                        type="button"
                        onClick={onClick}
                        title="Open journal entry"
                        className="cursor-pointer rounded p-0.5 text-slate-400 hover:bg-slate-100 hover:text-slate-700 dark:hover:bg-slate-800 dark:hover:text-slate-200"
                    >
                        <ChevronRight className="h-3.5 w-3.5" />
                    </button>
                ) : (
                    <ChevronRight className="h-3.5 w-3.5 text-slate-300 transition-colors group-hover:text-slate-500 dark:text-slate-600 dark:group-hover:text-slate-400" />
                )}
            </div>
        </div>
    );
}
