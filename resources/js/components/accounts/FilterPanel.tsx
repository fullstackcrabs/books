import React, { useEffect, useRef, useState } from 'react';
import { subtypeLabel } from '@/lib/coa';
import type { AccountType } from '@/types/books';

export interface FilterState {
    status: string[];
    types: AccountType[];
    subtypes: string[];
}

export const emptyFilters: FilterState = {
    status: ['active'],
    types: [],
    subtypes: [],
};

interface FilterPanelProps {
    filters: FilterState;
    onChange: (filters: FilterState) => void;
    availableSubtypes: string[];
}

const STATUS_OPTIONS = [
    { value: 'active', label: 'Active' },
    { value: 'deactivated', label: 'Deactivated' },
];

const TYPE_OPTIONS: { value: AccountType; label: string; color: string }[] = [
    { value: 'asset', label: 'Asset', color: '#2e7d32' },
    { value: 'cost_of_revenue', label: 'Cost of Revenue', color: '#4e342e' },
    { value: 'equity', label: 'Equity', color: '#6a1b9a' },
    { value: 'expense', label: 'Operating Expenses', color: '#c62828' },
    { value: 'revenue', label: 'Revenue', color: '#1565c0' },
    { value: 'liability', label: 'Liability', color: '#e65100' },
    { value: 'other_expense', label: 'Other Expenses', color: '#b71c1c' },
    { value: 'other_income', label: 'Other Income', color: '#00838f' },
];

const StatusIcon = () => (
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
        <circle cx="12" cy="12" r="10" />
        <path d="M8 14s1.5 2 4 2 4-2 4-2" />
        <line x1="9" y1="9" x2="9.01" y2="9" />
        <line x1="15" y1="9" x2="15.01" y2="9" />
    </svg>
);

const TypeIcon = () => (
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
        <rect x="3" y="3" width="7" height="7" />
        <rect x="14" y="3" width="7" height="7" />
        <rect x="3" y="14" width="7" height="7" />
        <rect x="14" y="14" width="7" height="7" />
    </svg>
);

const SubtypeIcon = () => (
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
        <path d="M20.59 13.41l-7.17 7.17a2 2 0 01-2.83 0L2 12V2h10l8.59 8.59a2 2 0 010 2.82z" />
        <line x1="7" y1="7" x2="7.01" y2="7" />
    </svg>
);

const Section: React.FC<{
    title: string;
    icon: React.ReactNode;
    count?: number;
    defaultOpen?: boolean;
    children: React.ReactNode;
}> = ({ title, icon, count, defaultOpen = false, children }) => {
    const [open, setOpen] = useState(defaultOpen);

    return (
        <div className="border-b border-gray-200 dark:border-slate-700">
            <button
                type="button"
                onClick={() => setOpen(!open)}
                className="flex w-full cursor-pointer items-center gap-2 border-none bg-transparent px-4 py-3 text-[0.85rem] font-semibold text-slate-800 dark:text-slate-200"
            >
                <svg
                    width="12"
                    height="12"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="2.5"
                    style={{
                        transform: open ? 'rotate(90deg)' : 'rotate(0deg)',
                        transition: 'transform 0.15s',
                    }}
                >
                    <path d="M9 18l6-6-6-6" />
                </svg>
                {icon}
                <span className="flex-1 text-left">{title}</span>
                {count != null && count > 0 && (
                    <span className="flex h-5 w-5 items-center justify-center rounded-full bg-[#2a9d8f] text-[0.7rem] font-bold text-white">
                        {count}
                    </span>
                )}
            </button>
            {open && <div className="px-4 pb-3 pl-9">{children}</div>}
        </div>
    );
};

const CheckboxRow: React.FC<{
    label: string;
    checked: boolean;
    onChange: (checked: boolean) => void;
    color?: string;
    icon?: React.ReactNode;
}> = ({ label, checked, onChange, color, icon }) => (
    <label className="flex cursor-pointer items-center gap-2 py-1 text-[0.85rem] text-gray-700 dark:text-slate-300">
        {icon && (
            <span style={{ color: color || '#64748b' }} className="flex items-center">
                {icon}
            </span>
        )}
        {color && !icon && <span className="h-2 w-2 shrink-0 rounded-full" style={{ background: color }} />}
        <span className="flex-1">{label}</span>
        <input
            type="checkbox"
            checked={checked}
            onChange={(e) => onChange(e.target.checked)}
            className="h-[18px] w-[18px] cursor-pointer accent-[#2a9d8f]"
        />
    </label>
);

export const FilterPanel: React.FC<FilterPanelProps> = ({ filters, onChange, availableSubtypes }) => {
    const toggleStatus = (value: string) => {
        const next = filters.status.includes(value) ? [] : [value];
        onChange({ ...filters, status: next });
    };

    const toggleType = (value: AccountType, checked: boolean) => {
        const next = checked ? [...filters.types, value] : filters.types.filter((t) => t !== value);
        onChange({ ...filters, types: next });
    };

    const toggleSubtype = (value: string, checked: boolean) => {
        const next = checked ? [...filters.subtypes, value] : filters.subtypes.filter((s) => s !== value);
        onChange({ ...filters, subtypes: next });
    };

    return (
        <>
            <Section title="Status" icon={<StatusIcon />} count={filters.status.length} defaultOpen>
                {STATUS_OPTIONS.map((opt) => (
                    <label
                        key={opt.value}
                        className="flex cursor-pointer items-center gap-2 py-1 text-[0.85rem] text-gray-700 dark:text-slate-300"
                    >
                        <span
                            className="h-2 w-2 shrink-0 rounded-full"
                            style={{
                                background: opt.value === 'active' ? '#22c55e' : '#94a3b8',
                            }}
                        />
                        <span className="flex-1">{opt.label}</span>
                        <input
                            type="radio"
                            name="status-filter"
                            checked={filters.status.includes(opt.value)}
                            onChange={() => toggleStatus(opt.value)}
                            className="h-[18px] w-[18px] cursor-pointer accent-[#2a9d8f]"
                        />
                    </label>
                ))}
            </Section>

            <Section title="Type" icon={<TypeIcon />} count={filters.types.length}>
                {TYPE_OPTIONS.map((opt) => (
                    <CheckboxRow
                        key={opt.value}
                        label={opt.label}
                        checked={filters.types.includes(opt.value)}
                        onChange={(c) => toggleType(opt.value, c)}
                        color={opt.color}
                    />
                ))}
            </Section>

            <Section title="Subtype" icon={<SubtypeIcon />} count={filters.subtypes.length}>
                {availableSubtypes.map((sub) => (
                    <CheckboxRow
                        key={sub}
                        label={subtypeLabel(sub)}
                        checked={filters.subtypes.includes(sub)}
                        onChange={(c) => toggleSubtype(sub, c)}
                    />
                ))}
            </Section>
        </>
    );
};

export const FilterChips: React.FC<{
    filters: FilterState;
    onChange: (filters: FilterState) => void;
}> = ({ filters, onChange }) => {
    const chips: React.ReactNode[] = [];

    for (const s of filters.status) {
        const label = STATUS_OPTIONS.find((o) => o.value === s)?.label ?? s;
        chips.push(
            <span
                key={`status-${s}`}
                className="inline-flex items-center gap-1 whitespace-nowrap rounded-[20px] border border-slate-300 bg-slate-50 px-2.5 py-0.5 text-xs font-semibold text-slate-700 dark:border-slate-600 dark:bg-slate-700 dark:text-slate-200"
            >
                <span
                    className="h-[7px] w-[7px] shrink-0 rounded-full"
                    style={{ background: s === 'active' ? '#22c55e' : '#94a3b8' }}
                />
                {label}
                <button
                    type="button"
                    aria-label={`Remove ${label} filter`}
                    className="touch-target flex cursor-pointer items-center border-none bg-transparent p-0 text-[0.9rem] leading-none text-slate-400 dark:text-slate-500"
                    onClick={() => onChange({ ...filters, status: [] })}
                >
                    ×
                </button>
            </span>,
        );
    }

    for (const t of filters.types) {
        const opt = TYPE_OPTIONS.find((o) => o.value === t);
        const label = opt?.label ?? t;
        chips.push(
            <span
                key={`type-${t}`}
                className="inline-flex items-center gap-1 whitespace-nowrap rounded-[20px] border border-slate-300 bg-slate-50 px-2.5 py-0.5 text-xs font-semibold text-slate-700 dark:border-slate-600 dark:bg-slate-700 dark:text-slate-200"
            >
                {label}
                <button
                    type="button"
                    aria-label={`Remove ${label} filter`}
                    className="touch-target flex cursor-pointer items-center border-none bg-transparent p-0 text-[0.9rem] leading-none text-slate-400 dark:text-slate-500"
                    onClick={() => onChange({ ...filters, types: filters.types.filter((v) => v !== t) })}
                >
                    ×
                </button>
            </span>,
        );
    }

    for (const sub of filters.subtypes) {
        const label = subtypeLabel(sub);
        chips.push(
            <span
                key={`subtype-${sub}`}
                className="inline-flex items-center gap-1 whitespace-nowrap rounded-[20px] border border-slate-300 bg-slate-50 px-2.5 py-0.5 text-xs font-semibold text-slate-700 dark:border-slate-600 dark:bg-slate-700 dark:text-slate-200"
            >
                {label}
                <button
                    type="button"
                    aria-label={`Remove ${label} filter`}
                    className="touch-target flex cursor-pointer items-center border-none bg-transparent p-0 text-[0.9rem] leading-none text-slate-400 dark:text-slate-500"
                    onClick={() => onChange({ ...filters, subtypes: filters.subtypes.filter((v) => v !== sub) })}
                >
                    ×
                </button>
            </span>,
        );
    }

    return <>{chips}</>;
};

export const FilterDrawer: React.FC<{
    open: boolean;
    onClose: () => void;
    filters: FilterState;
    onChange: (filters: FilterState) => void;
    availableSubtypes: string[];
    anchorRef?: React.RefObject<HTMLButtonElement | null>;
}> = ({ open, onClose, filters, onChange, availableSubtypes, anchorRef }) => {
    const ref = useRef<HTMLDivElement>(null);
    const [position, setPosition] = useState<{ top: number; left: number }>({ top: 0, left: 0 });

    useEffect(() => {
        if (open && anchorRef?.current) {
            const rect = anchorRef.current.getBoundingClientRect();
            setPosition({
                top: rect.bottom + 6,
                left: rect.left,
            });
        }
    }, [open, anchorRef]);

    useEffect(() => {
        const handleClickOutside = (e: MouseEvent) => {
            if (ref.current && !ref.current.contains(e.target as Node)) {
                if (anchorRef?.current?.contains(e.target as Node)) return;
                onClose();
            }
        };
        if (open) {
            document.addEventListener('mousedown', handleClickOutside);
        }
        return () => document.removeEventListener('mousedown', handleClickOutside);
    }, [open, onClose, anchorRef]);

    if (!open) return null;

    return (
        <div
            ref={ref}
            className="fixed z-50 overflow-y-auto overflow-x-hidden rounded-xl border border-gray-200 bg-white dark:border-slate-700 dark:bg-slate-800"
            style={{
                top: position.top,
                left: position.left,
                width: 264,
                maxHeight: 'calc(100vh - 120px)',
                boxShadow: '0 8px 30px rgba(0,0,0,0.12), 0 2px 8px rgba(0,0,0,0.08)',
            }}
        >
            <div className="flex items-center justify-between border-b border-gray-200 px-4 py-3 dark:border-slate-700">
                <span className="text-sm font-bold text-slate-800 dark:text-slate-200">Filters</span>
                <button
                    type="button"
                    aria-label="Close filters"
                    onClick={onClose}
                    className="flex h-6 min-h-11 w-6 min-w-11 cursor-pointer items-center justify-center rounded-full border-none bg-transparent text-slate-400 hover:text-slate-600 lg:min-h-0 lg:min-w-0 dark:text-slate-500 dark:hover:text-slate-300"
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
                        <path d="M18 6L6 18" />
                        <path d="M6 6l12 12" />
                    </svg>
                </button>
            </div>

            <FilterPanel filters={filters} onChange={onChange} availableSubtypes={availableSubtypes} />
        </div>
    );
};
