import React, { useEffect, useMemo, useRef, useState } from 'react';
import { useTheme } from '@/components/ThemeContext';
import { BIR_INCOME_CATEGORY_OPTIONS, SUBTYPE_OPTIONS_BY_TYPE, VAT_CLASSIFICATION_OPTIONS } from '@/lib/coa';
import type { AccountType, BirTaxMetadata, VatClassification } from '@/types/books';
import { ICON_NAMES, ICON_PATHS } from './icons';

export interface ParentCategoryOption {
    id: string;
    name: string;
    accountNumber?: string;
    accountType?: AccountType;
    subtype?: string;
}

export interface CategoryFormData extends BirTaxMetadata {
    name: string;
    accountNumber?: string;
    description?: string;
    accountType: AccountType;
    subtype?: string;
    parentId?: string;
    icon?: string;
}

interface CategoryFormProps {
    parentCategories: ParentCategoryOption[];
    initialData?: CategoryFormData & { id?: string };
    onSubmit: (data: CategoryFormData) => void;
    onCancel: () => void;
    onDeactivate?: () => void;
    isActive?: boolean;
    isLoading?: boolean;
}

interface IconDef {
    id: string;
    label: string;
}

function iconIdToLabel(id: string): string {
    return id.replace(/([a-z])([A-Z])/g, '$1 $2').replace(/(\D)(\d)/g, '$1 $2');
}

export const iconLibrary: IconDef[] = ICON_NAMES.map((id) => ({
    id,
    label: iconIdToLabel(id),
}));

export function renderIconSvg(iconId: string, size = 20): React.ReactElement | null {
    const pathData = ICON_PATHS[iconId];
    if (!pathData) return null;
    return (
        <svg
            width={size}
            height={size}
            viewBox="0 0 24 24"
            fill="none"
            style={{ color: 'inherit' }}
            dangerouslySetInnerHTML={{ __html: pathData }}
        />
    );
}

const subtypesByType = SUBTYPE_OPTIONS_BY_TYPE;

export const SUBTYPE_ICONS: Record<string, string> = {
    account_receivable: 'CoinsHand',
    accrued_revenue: 'CalendarDollar01',
    asset_clearing: 'ArrowSwitch',
    bank_accounts: 'Bank',
    fixed_assets: 'Couch',
    goodwill: 'Goodwill',
    intangible_assets: 'IntangibleAssets',
    inventory: 'Inventory',
    investments: 'TrendUp01',
    other_current_assets: 'OtherCurrentAssets',
    other_long_term_assets: 'OtherCurrentAssets',
    prepaid_expenses: 'CalendarDollar01',
    shareholder_loans: 'Shareholders',
    uncategorized_assets: 'QuestionTransaction',
    accounts_payable: 'CoinsHand02',
    accrued_expenses: 'CalendarDollar01',
    convertible_notes: 'Certificate01',
    credit_cards: 'CreditCard',
    deferred_revenue: 'DeferredRevenue',
    liability_clearing: 'ArrowSwitch',
    long_term_debt: 'Debt',
    other_current_liabilities: 'Iou',
    other_long_term_liabilities: 'Iou',
    payroll_liabilities: 'UserCoins01',
    short_term_debt: 'Debt',
    additional_paid_in_capital: 'AdditionalPaidInCapital',
    common_stock: 'Certificate01',
    other_comprehensive_income: 'OtherComprehensiveIncome',
    owners_equity: 'UserCoins01',
    preferred_stock: 'Certificate01',
    retained_earnings: 'RetainedEarning',
    safes: 'Award03',
    treasury_stock: 'BankDollar',
    uncategorized_equity: 'QuestionTransaction',
    partner_revenue: 'PartnerRevenue',
    refunds_discounts: 'RefundAndDiscount',
    sales_revenue: 'SvgTagDollar',
    subscription_revenue: 'SubscriptionRevenue',
    transaction_revenue: 'Transaction',
    uncategorized_income: 'QuestionTransaction',
    cost_of_goods: 'BankNoteScissors01',
    cost_of_labor: 'Salary',
    hosting_fees: 'HostingFee',
    other_cost_of_revenue: 'BagDollar01',
    payment_processing_fees: 'PaymentProcessingFee',
    bad_debt_expense: 'BadDebtExpense',
    bank_fees: 'BankNoteScissors01',
    business_application_software: 'Apps',
    facilities: 'Facilities',
    general_operations: 'Operations',
    insurance: 'Insurance',
    payroll_expenses: 'Salary',
    professional_fees: 'Award03',
    sales_marketing: 'Announcement04',
    supplies_and_materials: 'PaperClip',
    travel_entertainment: 'Travel',
    uncategorized_expenses: 'QuestionTransaction',
    credit_card_rewards: 'CreditCardRewards',
    interests_dividends: 'Percent',
    other_miscellaneous_income: 'OtherIncome',
    depreciation_amortization: 'DepreciationAndAmortization',
    interest_expense: 'Percent',
    other_miscellaneous_expenses: 'OtherExpenses',
    taxes: 'CoinsStacked03',
};

const ACCOUNT_TYPE_OPTIONS: { value: AccountType; label: string }[] = [
    { value: 'asset', label: 'Asset' },
    { value: 'liability', label: 'Liability' },
    { value: 'equity', label: 'Equity' },
    { value: 'revenue', label: 'Revenue' },
    { value: 'expense', label: 'Operating Expenses' },
    { value: 'cost_of_revenue', label: 'Cost of Revenue' },
    { value: 'other_income', label: 'Other Income' },
    { value: 'other_expense', label: 'Other Expenses' },
];

const AccountTypePicker: React.FC<{
    value: AccountType;
    onChange: (val: AccountType) => void;
    disabled?: boolean;
}> = ({ value, onChange, disabled }) => {
    const [open, setOpen] = useState(false);
    const [highlightIdx, setHighlightIdx] = useState(-1);
    const containerRef = useRef<HTMLDivElement>(null);

    const selected = ACCOUNT_TYPE_OPTIONS.find((o) => o.value === value);

    useEffect(() => {
        const handler = (e: MouseEvent) => {
            if (containerRef.current && !containerRef.current.contains(e.target as Node)) {
                setOpen(false);
            }
        };
        document.addEventListener('mousedown', handler);
        return () => document.removeEventListener('mousedown', handler);
    }, []);

    const handleKeyDown = (e: React.KeyboardEvent) => {
        if (!open) return;
        switch (e.key) {
            case 'ArrowDown':
                e.preventDefault();
                setHighlightIdx((i) => Math.min(i + 1, ACCOUNT_TYPE_OPTIONS.length - 1));
                break;
            case 'ArrowUp':
                e.preventDefault();
                setHighlightIdx((i) => Math.max(i - 1, 0));
                break;
            case 'Enter':
                e.preventDefault();
                if (ACCOUNT_TYPE_OPTIONS[highlightIdx]) {
                    onChange(ACCOUNT_TYPE_OPTIONS[highlightIdx].value);
                    setOpen(false);
                }
                break;
            case 'Escape':
                e.preventDefault();
                setOpen(false);
                break;
        }
    };

    return (
        <div ref={containerRef} className="relative" onKeyDown={handleKeyDown}>
            <button
                type="button"
                disabled={disabled}
                onClick={() => !disabled && setOpen((o) => !o)}
                className={`flex w-full cursor-pointer items-center justify-between gap-2 rounded-lg border border-gray-200 bg-white px-3 py-2.5 text-sm text-[var(--color-app-text-navy)] transition-all dark:border-slate-600 dark:bg-slate-800 dark:text-slate-200 ${disabled ? 'cursor-not-allowed opacity-60' : ''}`}
            >
                <span className="truncate">{selected?.label ?? 'Select account type...'}</span>
                <svg
                    width="14"
                    height="14"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="2.5"
                    className="shrink-0 opacity-40"
                >
                    <path d="M6 9l6 6 6-6" />
                </svg>
            </button>

            {open && (
                <div
                    className="absolute z-50 mt-1 w-full overflow-hidden rounded-xl border border-gray-200 bg-white dark:border-slate-700 dark:bg-slate-800"
                    style={{ boxShadow: '0 8px 32px rgba(0,0,0,0.12), 0 2px 8px rgba(0,0,0,0.06)' }}
                >
                    {ACCOUNT_TYPE_OPTIONS.map((opt, idx) => {
                        const isSelected = opt.value === value;
                        const isHighlighted = idx === highlightIdx;
                        return (
                            <button
                                key={opt.value}
                                type="button"
                                onMouseEnter={() => setHighlightIdx(idx)}
                                onClick={() => {
                                    onChange(opt.value);
                                    setOpen(false);
                                }}
                                className={`flex h-11 w-full cursor-pointer items-center justify-between px-4 text-sm transition-colors ${
                                    isSelected
                                        ? 'bg-[var(--color-app-bg-light-teal,#eaf6f6)] text-[var(--color-app-header-teal)] dark:bg-teal-900/30'
                                        : isHighlighted
                                          ? 'bg-slate-50 text-[var(--color-app-text-navy)] dark:bg-slate-700 dark:text-slate-200'
                                          : 'text-[var(--color-app-text-navy)] dark:text-slate-200'
                                }`}
                            >
                                <span>{opt.label}</span>
                                {isSelected && (
                                    <svg
                                        width="16"
                                        height="16"
                                        viewBox="0 0 24 24"
                                        fill="none"
                                        stroke="currentColor"
                                        strokeWidth="2.5"
                                        className="opacity-60"
                                    >
                                        <path d="M20 6L9 17l-5-5" />
                                    </svg>
                                )}
                            </button>
                        );
                    })}
                </div>
            )}
        </div>
    );
};

const ITEM_HEIGHT = 44;
const MAX_VISIBLE = 6;

const SubtypePicker: React.FC<{
    value: string;
    onChange: (val: string) => void;
    options: ReadonlyArray<{ value: string; label: string }>;
    disabled?: boolean;
}> = ({ value, onChange, options, disabled }) => {
    const [open, setOpen] = useState(false);
    const [query, setQuery] = useState('');
    const [highlightIdx, setHighlightIdx] = useState(0);
    const containerRef = useRef<HTMLDivElement>(null);
    const inputRef = useRef<HTMLInputElement>(null);
    const listRef = useRef<HTMLDivElement>(null);

    const filtered = useMemo(() => {
        if (!query.trim()) return options;
        const q = query.toLowerCase();
        return options.filter((o) => o.label.toLowerCase().includes(q));
    }, [options, query]);

    useEffect(() => {
        const handler = (e: MouseEvent) => {
            if (containerRef.current && !containerRef.current.contains(e.target as Node)) {
                setOpen(false);
                setQuery('');
            }
        };
        document.addEventListener('mousedown', handler);
        return () => document.removeEventListener('mousedown', handler);
    }, []);

    useEffect(() => {
        setHighlightIdx(0);
    }, [filtered.length]);

    useEffect(() => {
        if (!listRef.current || highlightIdx < 0) return;
        const el = listRef.current.children[highlightIdx] as HTMLElement | undefined;
        if (el) el.scrollIntoView({ block: 'nearest' });
    }, [highlightIdx]);

    useEffect(() => {
        if (open && inputRef.current) inputRef.current.focus();
    }, [open]);

    const handleSelect = (val: string) => {
        onChange(val);
        setOpen(false);
        setQuery('');
    };

    const handleKeyDown = (e: React.KeyboardEvent) => {
        if (!open) return;
        switch (e.key) {
            case 'ArrowDown':
                e.preventDefault();
                setHighlightIdx((i) => Math.min(i + 1, filtered.length - 1));
                break;
            case 'ArrowUp':
                e.preventDefault();
                setHighlightIdx((i) => Math.max(i - 1, 0));
                break;
            case 'Enter':
                e.preventDefault();
                if (filtered[highlightIdx]) handleSelect(filtered[highlightIdx].value);
                break;
            case 'Escape':
                e.preventDefault();
                setOpen(false);
                setQuery('');
                break;
        }
    };

    const selected = options.find((o) => o.value === value);
    const selectedIcon = value ? SUBTYPE_ICONS[value] : null;

    return (
        <div ref={containerRef} className="relative">
            {!open ? (
                <button
                    type="button"
                    disabled={disabled}
                    onClick={() => !disabled && setOpen(true)}
                    className={`flex w-full cursor-pointer items-center justify-between gap-2.5 rounded-lg border border-gray-200 bg-white px-3 py-2.5 text-sm text-[var(--color-app-text-navy)] transition-all dark:border-slate-600 dark:bg-slate-800 dark:text-slate-200 ${disabled ? 'cursor-not-allowed opacity-60' : ''}`}
                >
                    <span className="flex items-center gap-2.5 truncate">
                        {selectedIcon && (
                            <span className="flex h-[22px] w-[22px] shrink-0 items-center justify-center">
                                {renderIconSvg(selectedIcon, 20)}
                            </span>
                        )}
                        <span style={{ opacity: selected ? 1 : 0.5 }}>
                            {selected ? selected.label : 'Select subtype...'}
                        </span>
                    </span>
                    <svg
                        width="14"
                        height="14"
                        viewBox="0 0 24 24"
                        fill="none"
                        stroke="currentColor"
                        strokeWidth="2.5"
                        className="shrink-0 opacity-40"
                    >
                        <path d="M6 9l6 6 6-6" />
                    </svg>
                </button>
            ) : (
                <div className="flex w-full items-center gap-2.5 rounded-lg border-2 border-[var(--color-app-header-teal)] bg-white px-3 py-2.5 text-sm dark:bg-slate-800">
                    <svg
                        width="16"
                        height="16"
                        viewBox="0 0 24 24"
                        fill="none"
                        stroke="#94a3b8"
                        strokeWidth="2"
                        className="shrink-0"
                    >
                        <circle cx="11" cy="11" r="8" />
                        <path d="m21 21-4.35-4.35" />
                    </svg>
                    <input
                        ref={inputRef}
                        type="text"
                        value={query}
                        onChange={(e) => setQuery(e.target.value)}
                        onKeyDown={handleKeyDown}
                        placeholder="Type to filter..."
                        className="flex-1 bg-transparent text-base text-[var(--color-app-text-navy)] outline-none placeholder:text-gray-400 sm:text-sm dark:text-slate-200 dark:placeholder:text-slate-500"
                    />
                </div>
            )}

            {open && (
                <div
                    className="absolute z-50 mt-1 w-full overflow-hidden rounded-xl border border-gray-200 bg-white dark:border-slate-700 dark:bg-slate-800"
                    style={{ boxShadow: '0 8px 32px rgba(0,0,0,0.12), 0 2px 8px rgba(0,0,0,0.06)' }}
                >
                    <div ref={listRef} style={{ maxHeight: MAX_VISIBLE * ITEM_HEIGHT, overflowY: 'auto' }}>
                        {filtered.length === 0 && (
                            <div
                                className="flex items-center px-4 text-sm text-gray-400"
                                style={{ height: ITEM_HEIGHT }}
                            >
                                No matching subtypes
                            </div>
                        )}
                        {filtered.map((opt, idx) => {
                            const subIcon = SUBTYPE_ICONS[opt.value];
                            const isSelected = opt.value === value;
                            const isHighlighted = idx === highlightIdx;
                            return (
                                <button
                                    key={opt.value}
                                    type="button"
                                    onMouseEnter={() => setHighlightIdx(idx)}
                                    onClick={() => handleSelect(opt.value)}
                                    className={`flex w-full cursor-pointer items-center gap-3 px-4 text-sm transition-colors ${
                                        isSelected
                                            ? 'bg-[var(--color-app-bg-light-teal,#eaf6f6)] text-[var(--color-app-header-teal)] dark:bg-teal-900/30'
                                            : isHighlighted
                                              ? 'bg-slate-50 text-[var(--color-app-text-navy)] dark:bg-slate-700 dark:text-slate-200'
                                              : 'text-[var(--color-app-text-navy)] dark:text-slate-200'
                                    }`}
                                    style={{ height: ITEM_HEIGHT, minHeight: ITEM_HEIGHT }}
                                >
                                    {subIcon && (
                                        <span className="flex h-[22px] w-[22px] shrink-0 items-center justify-center opacity-75">
                                            {renderIconSvg(subIcon, 18)}
                                        </span>
                                    )}
                                    <span className="flex-1 truncate text-left">{opt.label}</span>
                                    {isSelected && (
                                        <svg
                                            width="18"
                                            height="18"
                                            viewBox="0 0 24 24"
                                            fill="none"
                                            stroke="currentColor"
                                            strokeWidth="2.5"
                                            className="shrink-0 opacity-60"
                                        >
                                            <path d="M20 6L9 17l-5-5" />
                                        </svg>
                                    )}
                                </button>
                            );
                        })}
                    </div>
                </div>
            )}
        </div>
    );
};

const ParentCategoryPicker: React.FC<{
    value: string;
    onChange: (val: string) => void;
    parents: ParentCategoryOption[];
}> = ({ value, onChange, parents }) => {
    const [open, setOpen] = useState(false);
    const [query, setQuery] = useState('');
    const [highlightIdx, setHighlightIdx] = useState(0);
    const containerRef = useRef<HTMLDivElement>(null);
    const inputRef = useRef<HTMLInputElement>(null);
    const listRef = useRef<HTMLDivElement>(null);

    const allOptions = useMemo(
        () => [
            { value: '', label: 'None (Root Category)' },
            ...parents.map((p) => ({
                value: p.id,
                label: p.accountNumber ? `${p.name} (${p.accountNumber})` : p.name,
            })),
        ],
        [parents],
    );

    const filtered = useMemo(() => {
        if (!query.trim()) return allOptions;
        const q = query.toLowerCase();
        return allOptions.filter((o) => o.label.toLowerCase().includes(q));
    }, [allOptions, query]);

    useEffect(() => {
        const handler = (e: MouseEvent) => {
            if (containerRef.current && !containerRef.current.contains(e.target as Node)) {
                setOpen(false);
                setQuery('');
            }
        };
        document.addEventListener('mousedown', handler);
        return () => document.removeEventListener('mousedown', handler);
    }, []);

    useEffect(() => {
        setHighlightIdx(0);
    }, [filtered.length]);

    useEffect(() => {
        if (!listRef.current || highlightIdx < 0) return;
        const el = listRef.current.children[highlightIdx] as HTMLElement | undefined;
        if (el) el.scrollIntoView({ block: 'nearest' });
    }, [highlightIdx]);

    useEffect(() => {
        if (open && inputRef.current) inputRef.current.focus();
    }, [open]);

    const handleSelect = (val: string) => {
        onChange(val);
        setOpen(false);
        setQuery('');
    };

    const handleKeyDown = (e: React.KeyboardEvent) => {
        if (!open) return;
        switch (e.key) {
            case 'ArrowDown':
                e.preventDefault();
                setHighlightIdx((i) => Math.min(i + 1, filtered.length - 1));
                break;
            case 'ArrowUp':
                e.preventDefault();
                setHighlightIdx((i) => Math.max(i - 1, 0));
                break;
            case 'Enter':
                e.preventDefault();
                if (filtered[highlightIdx]) handleSelect(filtered[highlightIdx].value);
                break;
            case 'Escape':
                e.preventDefault();
                setOpen(false);
                setQuery('');
                break;
        }
    };

    const selected = allOptions.find((o) => o.value === value);

    return (
        <div ref={containerRef} className="relative">
            {!open ? (
                <button
                    type="button"
                    onClick={() => setOpen(true)}
                    className="flex w-full cursor-pointer items-center justify-between gap-2 rounded-lg border border-gray-200 bg-white px-3 py-2.5 text-sm text-[var(--color-app-text-navy)] transition-all dark:border-slate-600 dark:bg-slate-800 dark:text-slate-200"
                >
                    <span className="truncate" style={{ opacity: selected ? 1 : 0.5 }}>
                        {selected ? selected.label : 'Select parent...'}
                    </span>
                    <svg
                        width="14"
                        height="14"
                        viewBox="0 0 24 24"
                        fill="none"
                        stroke="currentColor"
                        strokeWidth="2.5"
                        className="shrink-0 opacity-40"
                    >
                        <path d="M6 9l6 6 6-6" />
                    </svg>
                </button>
            ) : (
                <div className="flex w-full items-center gap-2.5 rounded-lg border-2 border-[var(--color-app-header-teal)] bg-white px-3 py-2.5 text-sm dark:bg-slate-800">
                    <svg
                        width="16"
                        height="16"
                        viewBox="0 0 24 24"
                        fill="none"
                        stroke="#94a3b8"
                        strokeWidth="2"
                        className="shrink-0"
                    >
                        <circle cx="11" cy="11" r="8" />
                        <path d="m21 21-4.35-4.35" />
                    </svg>
                    <input
                        ref={inputRef}
                        type="text"
                        value={query}
                        onChange={(e) => setQuery(e.target.value)}
                        onKeyDown={handleKeyDown}
                        placeholder="Type to filter..."
                        className="flex-1 bg-transparent text-base text-[var(--color-app-text-navy)] outline-none placeholder:text-gray-400 sm:text-sm dark:text-slate-200 dark:placeholder:text-slate-500"
                    />
                </div>
            )}

            {open && (
                <div
                    className="absolute z-50 mt-1 w-full overflow-hidden rounded-xl border border-gray-200 bg-white dark:border-slate-700 dark:bg-slate-800"
                    style={{ boxShadow: '0 8px 32px rgba(0,0,0,0.12), 0 2px 8px rgba(0,0,0,0.06)' }}
                >
                    <div ref={listRef} style={{ maxHeight: MAX_VISIBLE * ITEM_HEIGHT, overflowY: 'auto' }}>
                        {filtered.length === 0 && (
                            <div
                                className="flex items-center px-4 text-sm text-gray-400"
                                style={{ height: ITEM_HEIGHT }}
                            >
                                No matching categories
                            </div>
                        )}
                        {filtered.map((opt, idx) => {
                            const isSelected = opt.value === value;
                            const isHighlighted = idx === highlightIdx;
                            return (
                                <button
                                    key={opt.value || '__root__'}
                                    type="button"
                                    onMouseEnter={() => setHighlightIdx(idx)}
                                    onClick={() => handleSelect(opt.value)}
                                    className={`flex w-full cursor-pointer items-center gap-3 px-4 text-sm transition-colors ${
                                        isSelected
                                            ? 'bg-[var(--color-app-bg-light-teal,#eaf6f6)] text-[var(--color-app-header-teal)] dark:bg-teal-900/30'
                                            : isHighlighted
                                              ? 'bg-slate-50 text-[var(--color-app-text-navy)] dark:bg-slate-700 dark:text-slate-200'
                                              : 'text-[var(--color-app-text-navy)] dark:text-slate-200'
                                    }`}
                                    style={{ height: ITEM_HEIGHT, minHeight: ITEM_HEIGHT }}
                                >
                                    <span className="flex-1 truncate text-left">{opt.label}</span>
                                    {isSelected && (
                                        <svg
                                            width="18"
                                            height="18"
                                            viewBox="0 0 24 24"
                                            fill="none"
                                            stroke="currentColor"
                                            strokeWidth="2.5"
                                            className="shrink-0 opacity-60"
                                        >
                                            <path d="M20 6L9 17l-5-5" />
                                        </svg>
                                    )}
                                </button>
                            );
                        })}
                    </div>
                </div>
            )}
        </div>
    );
};

const IconPicker: React.FC<{
    value: string;
    onChange: (val: string) => void;
}> = ({ value, onChange }) => {
    const [open, setOpen] = useState(false);
    const [search, setSearch] = useState('');
    const ref = useRef<HTMLDivElement>(null);
    const { resolved } = useTheme();
    const isDark = resolved === 'dark';

    useEffect(() => {
        const handler = (e: MouseEvent) => {
            if (ref.current && !ref.current.contains(e.target as Node)) {
                setOpen(false);
            }
        };
        document.addEventListener('mousedown', handler);
        return () => document.removeEventListener('mousedown', handler);
    }, []);

    const hasIcon = value && ICON_PATHS[value];
    const filtered = search
        ? iconLibrary.filter(
              (i) =>
                  i.label.toLowerCase().includes(search.toLowerCase()) ||
                  i.id.toLowerCase().includes(search.toLowerCase()),
          )
        : iconLibrary;

    return (
        <div ref={ref} className="relative">
            <button
                type="button"
                aria-label="Choose category icon"
                onClick={() => setOpen(!open)}
                className="flex w-auto min-w-[56px] cursor-pointer items-center justify-center gap-2 rounded-lg border border-gray-200 bg-white p-2 text-sm text-[var(--color-app-text-navy)] transition-colors focus:border-[var(--color-app-header-teal)] focus:outline-none dark:border-slate-600 dark:bg-slate-800 dark:text-slate-200"
            >
                {hasIcon ? renderIconSvg(value) : <span className="opacity-40">?</span>}
                <svg width="10" height="10" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
                    <path d={open ? 'M18 15l-6-6-6 6' : 'M6 9l6 6 6-6'} />
                </svg>
            </button>

            {open && (
                <div
                    className="absolute top-full left-0 z-[200] mt-1 w-[240px] rounded-[10px] border border-gray-200 bg-white p-2 dark:border-slate-700 dark:bg-slate-800"
                    style={{
                        boxShadow: isDark ? '0 10px 40px rgba(0,0,0,0.4)' : '0 10px 40px rgba(0,0,0,0.18)',
                    }}
                >
                    <input
                        type="text"
                        value={search}
                        onChange={(e) => setSearch(e.target.value)}
                        placeholder="Find icon..."
                        className="mb-2 w-full rounded-lg border border-gray-200 bg-white px-3 py-2 text-base text-[var(--color-app-text-navy)] transition-colors focus:border-[var(--color-app-header-teal)] focus:outline-none sm:text-[0.8rem] dark:border-slate-600 dark:bg-slate-800 dark:text-slate-200"
                        autoFocus
                    />
                    <div className="grid max-h-[180px] grid-cols-5 gap-1 overflow-y-auto">
                        {filtered.map((icon) => (
                            <button
                                key={icon.id}
                                type="button"
                                title={icon.label}
                                onClick={() => {
                                    onChange(icon.id);
                                    setOpen(false);
                                    setSearch('');
                                }}
                                className={`flex h-10 w-10 cursor-pointer items-center justify-center rounded-lg transition-colors ${
                                    value === icon.id
                                        ? 'border-2 border-[#2a9d8f] bg-[#e0f2f1] text-[#32497f] dark:bg-[#1a332f] dark:text-teal-300'
                                        : 'border border-transparent bg-transparent text-[#32497f] hover:bg-[#f0f1f3] dark:text-slate-400 dark:hover:bg-slate-700'
                                }`}
                            >
                                {renderIconSvg(icon.id)}
                            </button>
                        ))}
                    </div>
                </div>
            )}
        </div>
    );
};

export const CategoryForm: React.FC<CategoryFormProps> = ({
    parentCategories,
    initialData,
    onSubmit,
    onCancel,
    onDeactivate,
    isActive = true,
    isLoading = false,
}) => {
    const isEditMode = !!initialData?.id;
    const isRootCategory = isEditMode && !initialData?.parentId;

    const [name, setName] = useState(initialData?.name ?? '');
    const [accountNumber, setAccountNumber] = useState(initialData?.accountNumber ?? '');
    const [description, setDescription] = useState(initialData?.description ?? '');
    const [accountType, setAccountType] = useState<AccountType>(initialData?.accountType ?? 'asset');
    const [subtype, setSubtype] = useState(initialData?.subtype ?? '');
    const [parentId, setParentId] = useState(initialData?.parentId ?? '');
    const [icon, setIcon] = useState(initialData?.icon ?? 'Bank');

    const [birIncomeCategory, setBirIncomeCategory] = useState(initialData?.bir_income_category ?? '');
    const [vatClassification, setVatClassification] = useState<VatClassification | ''>(
        initialData?.vat_classification ?? '',
    );
    const [isVatExempt, setIsVatExempt] = useState(Boolean(initialData?.is_vat_exempt));
    const [defaultAtcCode, setDefaultAtcCode] = useState(initialData?.default_atc_code ?? '');
    const [showBirSection, setShowBirSection] = useState(() =>
        Boolean(
            initialData?.bir_income_category ||
            initialData?.vat_classification ||
            initialData?.is_vat_exempt ||
            initialData?.default_atc_code,
        ),
    );

    useEffect(() => {
        if (initialData) {
            setName(initialData.name);
            setAccountNumber(initialData.accountNumber ?? '');
            setDescription(initialData.description ?? '');
            setAccountType(initialData.accountType);
            setSubtype(initialData.subtype ?? '');
            setParentId(initialData.parentId ?? '');
            setIcon(initialData.icon ?? 'Bank');
            setBirIncomeCategory(initialData.bir_income_category ?? '');
            setVatClassification(initialData.vat_classification ?? '');
            setIsVatExempt(Boolean(initialData.is_vat_exempt));
            setDefaultAtcCode(initialData.default_atc_code ?? '');
            setShowBirSection(
                Boolean(
                    initialData.bir_income_category ||
                    initialData.vat_classification ||
                    initialData.is_vat_exempt ||
                    initialData.default_atc_code,
                ),
            );
        }
    }, [initialData?.id, initialData?.parentId]);

    const availableSubtypes = useMemo(() => subtypesByType[accountType], [accountType]);

    const filteredParents = useMemo(
        () =>
            parentCategories.filter((p) => {
                if (initialData?.id && p.id === initialData.id) return false;
                return true;
            }),
        [parentCategories, initialData?.id],
    );

    const handleSubmit = (e: React.FormEvent) => {
        e.preventDefault();
        onSubmit({
            name: name.trim(),
            accountNumber: accountNumber.trim() || undefined,
            description: description.trim() || undefined,
            accountType,
            subtype: subtype || undefined,
            parentId: parentId || undefined,
            icon,
            bir_income_category: birIncomeCategory || null,
            vat_classification: vatClassification || null,
            is_vat_exempt: isVatExempt,
            default_atc_code: defaultAtcCode.trim().toUpperCase() || null,
        });
    };

    const handleTypeChange = (newType: AccountType) => {
        setAccountType(newType);
        const validSubtypes: string[] = subtypesByType[newType].map((s) => s.value);
        if (!validSubtypes.includes(subtype)) {
            setSubtype('');
        }
    };

    const inputClass =
        'w-full rounded-lg border border-gray-200 bg-white px-3 py-2.5 text-base text-[var(--color-app-text-navy)] transition-colors focus:border-[var(--color-app-header-teal)] focus:outline-none sm:text-sm dark:border-slate-600 dark:bg-slate-800 dark:text-slate-200';
    const labelClass = 'mb-1.5 block text-xs font-medium text-[var(--color-app-text-light)]';

    return (
        <div className="w-full shrink-0 overflow-hidden rounded-2xl bg-[var(--color-app-card)] shadow-[0_4px_24px_rgba(0,0,0,0.08)] lg:w-[360px]">
            <div className="flex items-center gap-3 rounded-t-xl bg-[var(--color-app-header-teal)] px-5 py-4 text-base font-semibold text-white">
                <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
                    <path d="M11 4H4a2 2 0 00-2 2v14a2 2 0 002 2h14a2 2 0 002-2v-7" />
                    <path d="M18.5 2.5a2.121 2.121 0 013 3L12 15l-4 1 1-4 9.5-9.5z" />
                </svg>
                <span className="font-semibold">{isEditMode ? 'Edit Category' : 'New Category'}</span>
            </div>

            <form onSubmit={handleSubmit}>
                <div className="flex flex-col gap-4 bg-white p-4 dark:bg-slate-800">
                    <div>
                        <label htmlFor="coa-name" className={labelClass}>
                            Category Name
                        </label>
                        <input
                            id="coa-name"
                            type="text"
                            value={name}
                            onChange={(e) => setName(e.target.value)}
                            placeholder="Enter category name..."
                            required
                            disabled={isRootCategory}
                            className={`${inputClass} ${isRootCategory ? 'cursor-not-allowed opacity-70' : ''}`}
                            title={isRootCategory ? 'Root category names cannot be changed' : undefined}
                        />
                    </div>

                    {(!isEditMode || !isRootCategory) && (
                        <div>
                            <label className={labelClass}>Parent Category</label>
                            <ParentCategoryPicker
                                value={parentId}
                                onChange={(newParentId) => {
                                    setParentId(newParentId);
                                    if (newParentId) {
                                        const selectedParent = parentCategories.find((p) => p.id === newParentId);
                                        if (selectedParent?.accountType) {
                                            handleTypeChange(selectedParent.accountType);
                                        }
                                        if (selectedParent?.subtype) {
                                            setSubtype(selectedParent.subtype);
                                        }
                                    }
                                }}
                                parents={filteredParents}
                            />
                        </div>
                    )}

                    <div>
                        <label className={labelClass}>Account Type</label>
                        <AccountTypePicker
                            value={accountType}
                            onChange={handleTypeChange}
                            disabled={isEditMode || !!parentId}
                        />
                    </div>

                    {(!isEditMode || !isRootCategory) && (
                        <div>
                            <label className={labelClass}>Subtype</label>
                            <SubtypePicker value={subtype} onChange={setSubtype} options={availableSubtypes} />
                        </div>
                    )}

                    <div className="flex gap-3">
                        <div className="shrink-0">
                            <label className={labelClass}>Icon</label>
                            <IconPicker value={icon} onChange={setIcon} />
                        </div>
                        <div className="flex-1">
                            <label htmlFor="coa-number" className={labelClass}>
                                Category Number{' '}
                                <span className="text-[10px] font-normal opacity-60">(auto-generated if empty)</span>
                            </label>
                            <input
                                id="coa-number"
                                type="text"
                                value={accountNumber}
                                onChange={(e) => setAccountNumber(e.target.value)}
                                placeholder="Auto-generated"
                                maxLength={16}
                                className={`${inputClass} tabular-figures font-mono`}
                            />
                        </div>
                    </div>

                    <div>
                        <label htmlFor="coa-description" className={labelClass}>
                            Description (Optional)
                        </label>
                        <textarea
                            id="coa-description"
                            value={description}
                            onChange={(e) => setDescription(e.target.value)}
                            placeholder="Enter a description..."
                            rows={2}
                            className={`${inputClass} min-h-[70px] resize-y`}
                        />
                    </div>

                    {/* Tax / BIR Metadata (aligned with buwiz-forms UniversalTaxPayload) */}
                    <div className="rounded-xl border border-gray-200 bg-slate-50/70 dark:border-slate-700 dark:bg-slate-900/40">
                        <button
                            type="button"
                            onClick={() => setShowBirSection((s) => !s)}
                            aria-expanded={showBirSection}
                            className="flex w-full cursor-pointer items-center justify-between px-3 py-2.5 text-left text-xs font-semibold text-[var(--color-app-text-navy)] dark:text-slate-200"
                        >
                            <span className="flex items-center gap-2">
                                <span className="inline-flex h-5 items-center rounded bg-teal-100 px-1.5 text-[10px] font-bold uppercase tracking-wide text-teal-800 dark:bg-teal-900/50 dark:text-teal-300">
                                    BIR
                                </span>
                                <span>Tax / BIR Metadata (Optional)</span>
                            </span>
                            <svg
                                width="14"
                                height="14"
                                viewBox="0 0 24 24"
                                fill="none"
                                stroke="currentColor"
                                strokeWidth="2.5"
                                className="opacity-50 transition-transform"
                                style={{ transform: showBirSection ? 'rotate(180deg)' : 'rotate(0deg)' }}
                            >
                                <path d="M6 9l6 6 6-6" />
                            </svg>
                        </button>

                        {showBirSection && (
                            <div className="flex flex-col gap-3 border-t border-gray-200 px-3 py-3 dark:border-slate-700">
                                <div>
                                    <label htmlFor="coa-bir-income-category" className={labelClass}>
                                        BIR Income / Expense Category
                                    </label>
                                    <select
                                        id="coa-bir-income-category"
                                        value={birIncomeCategory}
                                        onChange={(e) => setBirIncomeCategory(e.target.value)}
                                        className={inputClass}
                                    >
                                        <option value="">Not classified</option>
                                        {BIR_INCOME_CATEGORY_OPTIONS.map((opt) => (
                                            <option key={opt.value} value={opt.value}>
                                                {opt.label}
                                            </option>
                                        ))}
                                    </select>
                                </div>

                                <div>
                                    <label htmlFor="coa-vat-classification" className={labelClass}>
                                        VAT Classification
                                    </label>
                                    <select
                                        id="coa-vat-classification"
                                        value={vatClassification}
                                        onChange={(e) => {
                                            const val = e.target.value as VatClassification | '';
                                            setVatClassification(val);
                                            if (val === 'vat_exempt') {
                                                setIsVatExempt(true);
                                            }
                                        }}
                                        className={inputClass}
                                    >
                                        <option value="">None / Inherit</option>
                                        {VAT_CLASSIFICATION_OPTIONS.map((opt) => (
                                            <option key={opt.value} value={opt.value}>
                                                {opt.label}
                                            </option>
                                        ))}
                                    </select>
                                </div>

                                <div>
                                    <label htmlFor="coa-default-atc" className={labelClass}>
                                        Default ATC Code
                                    </label>
                                    <input
                                        id="coa-default-atc"
                                        type="text"
                                        value={defaultAtcCode}
                                        onChange={(e) => setDefaultAtcCode(e.target.value)}
                                        placeholder="e.g. WC158, WI010, PT010"
                                        maxLength={16}
                                        className={`${inputClass} font-mono uppercase`}
                                    />
                                </div>

                                <label className="flex cursor-pointer items-center gap-2.5 text-xs font-medium text-slate-700 dark:text-slate-300">
                                    <input
                                        type="checkbox"
                                        checked={isVatExempt}
                                        onChange={(e) => setIsVatExempt(e.target.checked)}
                                        className="h-4 w-4 cursor-pointer rounded accent-[#2a9d8f]"
                                    />
                                    <span>VAT-Exempt Account</span>
                                </label>
                            </div>
                        )}
                    </div>
                </div>

                {isEditMode && onDeactivate && (
                    <div className="bg-white px-4 pt-1 pb-4 dark:bg-slate-800">
                        <div
                            className={`overflow-hidden rounded-xl border bg-white dark:bg-slate-800 ${
                                isRootCategory
                                    ? 'border-gray-100 dark:border-slate-700'
                                    : 'border-gray-200 dark:border-slate-600'
                            }`}
                        >
                            <button
                                type="button"
                                className={`inline-flex w-full items-center justify-center border-none bg-white px-5 py-3 text-sm font-semibold transition-all dark:bg-slate-800 ${
                                    isRootCategory
                                        ? 'cursor-not-allowed text-gray-400 dark:text-slate-500'
                                        : isActive
                                          ? 'cursor-pointer text-red-500 hover:bg-red-50 dark:hover:bg-red-950/30'
                                          : 'cursor-pointer text-green-600 hover:bg-green-50 dark:hover:bg-green-950/30'
                                }`}
                                disabled={isRootCategory}
                                onClick={isRootCategory ? undefined : onDeactivate}
                                title={
                                    isRootCategory
                                        ? 'Root categories cannot be deactivated'
                                        : isActive
                                          ? 'Deactivate this category'
                                          : 'Activate this category'
                                }
                            >
                                {isActive ? 'Deactivate Category' : 'Activate Category'}
                            </button>
                        </div>
                    </div>
                )}

                <div className="flex justify-end gap-3 border-t border-gray-200 bg-white p-4 dark:border-slate-700 dark:bg-slate-800">
                    <button
                        type="button"
                        className="inline-flex cursor-pointer items-center justify-center gap-2 rounded-lg border border-gray-200 bg-white px-5 py-2.5 text-sm font-semibold text-[var(--color-app-text-navy)] transition-all hover:bg-[#f5f6f9] dark:border-slate-600 dark:bg-slate-700 dark:text-slate-200 dark:hover:bg-slate-600"
                        onClick={onCancel}
                    >
                        Cancel
                    </button>
                    <button
                        type="submit"
                        className="inline-flex cursor-pointer items-center justify-center gap-2 rounded-lg border-none bg-[var(--color-app-header-teal)] px-5 py-2.5 text-sm font-semibold text-white transition-all hover:bg-[#248f82] disabled:cursor-not-allowed disabled:opacity-50"
                        disabled={!name.trim() || isLoading}
                    >
                        {isLoading ? (isEditMode ? 'Saving...' : 'Creating...') : isEditMode ? 'Save' : 'Create'}
                    </button>
                </div>
            </form>
        </div>
    );
};

export default CategoryForm;
