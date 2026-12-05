import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { Check, ChevronDown, Search, X } from 'lucide-react';
import type { ComboboxOption } from '@/components/ui/Combobox';

export interface MultiCheckboxComboboxProps {
    options: ComboboxOption[];
    values: string[];
    onChange: (values: string[]) => void;
    placeholder?: string;
    searchPlaceholder?: string;
    emptyText?: string;
    disabled?: boolean;
    className?: string;
}

export function MultiCheckboxCombobox({
    options,
    values,
    onChange,
    placeholder = 'Select options...',
    searchPlaceholder = 'Search...',
    emptyText = 'No options found',
    disabled = false,
    className = '',
}: MultiCheckboxComboboxProps) {
    const [open, setOpen] = useState(false);
    const [search, setSearch] = useState('');
    const [mounted, setMounted] = useState(false);
    const [coords, setCoords] = useState({ top: 0, left: 0, width: 260 });

    const triggerRef = useRef<HTMLButtonElement>(null);
    const dropdownRef = useRef<HTMLDivElement>(null);
    const searchRef = useRef<HTMLInputElement>(null);

    useEffect(() => setMounted(true), []);

    const selectedSet = useMemo(() => new Set(values), [values]);

    const filtered = useMemo(() => {
        const q = search.trim().toLowerCase();
        if (!q) return options;
        return options.filter(
            (opt) =>
                !opt.isHeader &&
                (opt.label.toLowerCase().includes(q) || (opt.sublabel && opt.sublabel.toLowerCase().includes(q))),
        );
    }, [options, search]);

    const updatePosition = useCallback(() => {
        const trigger = triggerRef.current;
        if (!trigger) return;
        const rect = trigger.getBoundingClientRect();
        setCoords({
            top: rect.bottom + 4,
            left: Math.max(8, Math.min(rect.left, window.innerWidth - Math.max(rect.width, 240) - 8)),
            width: Math.max(rect.width, 240),
        });
    }, []);

    useLayoutEffect(() => {
        if (!open) return;
        updatePosition();
        window.addEventListener('resize', updatePosition);
        window.addEventListener('scroll', updatePosition, true);
        return () => {
            window.removeEventListener('resize', updatePosition);
            window.removeEventListener('scroll', updatePosition, true);
        };
    }, [open, updatePosition]);

    useEffect(() => {
        if (!open) {
            setSearch('');
            return;
        }
        const raf = requestAnimationFrame(() => searchRef.current?.focus());
        const onOutside = (e: MouseEvent) => {
            const target = e.target as Node;
            if (triggerRef.current?.contains(target) || dropdownRef.current?.contains(target)) return;
            setOpen(false);
        };
        document.addEventListener('mousedown', onOutside);
        return () => {
            cancelAnimationFrame(raf);
            document.removeEventListener('mousedown', onOutside);
        };
    }, [open]);

    const toggleValue = (val: string) => {
        if (selectedSet.has(val)) {
            onChange(values.filter((v) => v !== val));
        } else {
            onChange([...values, val]);
        }
    };

    const summaryLabel = useMemo(() => {
        if (values.length === 0) return null;
        if (values.length === 1) {
            return options.find((opt) => opt.value === values[0])?.label ?? values[0];
        }
        return `${values.length} selected`;
    }, [options, values]);

    return (
        <div className={`relative inline-block w-full ${className}`}>
            <button
                ref={triggerRef}
                type="button"
                disabled={disabled}
                onClick={() => !disabled && setOpen((prev) => !prev)}
                className="flex h-10 w-full items-center justify-between gap-2 rounded-lg border border-slate-200 bg-white px-3 text-left text-sm text-slate-900 transition-colors hover:border-slate-300 focus:border-[#2a9d8f] focus:ring-2 focus:ring-[#2a9d8f]/15 focus:outline-none disabled:cursor-not-allowed disabled:opacity-50 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-100"
            >
                <span className="truncate">
                    {summaryLabel ? (
                        <span className="font-medium">{summaryLabel}</span>
                    ) : (
                        <span className="text-slate-400 dark:text-slate-500">{placeholder}</span>
                    )}
                </span>
                <span className="flex shrink-0 items-center gap-1">
                    {values.length > 0 && !disabled && (
                        <span
                            role="button"
                            tabIndex={0}
                            aria-label="Clear selected items"
                            onClick={(e) => {
                                e.stopPropagation();
                                onChange([]);
                            }}
                            onKeyDown={(e) => {
                                if (e.key === 'Enter' || e.key === ' ') {
                                    e.preventDefault();
                                    e.stopPropagation();
                                    onChange([]);
                                }
                            }}
                            className="rounded p-0.5 text-slate-400 hover:bg-slate-100 hover:text-slate-600 dark:hover:bg-slate-800"
                        >
                            <X className="h-3.5 w-3.5" />
                        </span>
                    )}
                    <ChevronDown
                        className={`h-4 w-4 text-slate-400 transition-transform ${open ? 'rotate-180' : ''}`}
                    />
                </span>
            </button>

            {mounted &&
                open &&
                createPortal(
                    <div
                        ref={dropdownRef}
                        style={{ position: 'fixed', top: coords.top, left: coords.left, width: coords.width }}
                        className="z-[9999] overflow-hidden rounded-xl border border-slate-200 bg-white shadow-xl dark:border-slate-700 dark:bg-slate-900"
                    >
                        <div className="flex items-center gap-2 border-b border-slate-100 px-3 py-2 dark:border-slate-800">
                            <Search className="h-4 w-4 shrink-0 text-slate-400" />
                            <input
                                ref={searchRef}
                                type="text"
                                value={search}
                                onChange={(e) => setSearch(e.target.value)}
                                placeholder={searchPlaceholder}
                                className="w-full bg-transparent text-sm text-slate-900 placeholder:text-slate-400 focus:outline-none dark:text-slate-100"
                            />
                        </div>

                        <div className="max-h-64 overflow-y-auto p-1">
                            {filtered.length === 0 ? (
                                <div className="px-3 py-6 text-center text-xs text-slate-400">{emptyText}</div>
                            ) : (
                                filtered.map((opt) => {
                                    const checked = selectedSet.has(opt.value);
                                    return (
                                        <button
                                            key={opt.value}
                                            type="button"
                                            disabled={opt.disabled}
                                            onClick={() => toggleValue(opt.value)}
                                            className="flex w-full items-center gap-2.5 rounded-lg px-2.5 py-2 text-left text-sm text-slate-700 transition-colors hover:bg-slate-100 dark:text-slate-200 dark:hover:bg-slate-800"
                                        >
                                            <span
                                                className={`flex h-4 w-4 shrink-0 items-center justify-center rounded border transition-colors ${
                                                    checked
                                                        ? 'border-[#2a9d8f] bg-[#2a9d8f] text-white'
                                                        : 'border-slate-300 bg-white dark:border-slate-600 dark:bg-slate-900'
                                                }`}
                                            >
                                                {checked && <Check className="h-3 w-3" />}
                                            </span>
                                            <span className="min-w-0 flex-1">
                                                <span className="block truncate font-medium">{opt.label}</span>
                                                {opt.sublabel && (
                                                    <span className="block truncate text-xs text-slate-400">
                                                        {opt.sublabel}
                                                    </span>
                                                )}
                                            </span>
                                        </button>
                                    );
                                })
                            )}
                        </div>
                    </div>,
                    document.body,
                )}
        </div>
    );
}
