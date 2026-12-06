import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent, ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { Check, ChevronDown, Plus, Search, X } from 'lucide-react';

export interface ComboboxOption {
    value: string;
    label: string;
    sublabel?: string;
    group?: string;
    isHeader?: boolean;
    disabled?: boolean;
    indent?: number;
}

export interface ComboboxProps {
    options: ComboboxOption[];
    value: string;
    onChange: (value: string) => void;
    placeholder?: string;
    searchPlaceholder?: string;
    emptyText?: string;
    allowClear?: boolean;
    disabled?: boolean;
    className?: string;
    triggerClassName?: string;
    maxDropdownHeight?: number;
    onCreateNew?: (searchTerm: string) => void;
    createNewLabel?: string | ((searchTerm: string) => string);
    renderOption?: (option: ComboboxOption, isSelected: boolean) => ReactNode;
    renderValue?: (option: ComboboxOption | undefined) => ReactNode;
    id?: string;
    ariaLabel?: string;
}

export function Combobox({
    options,
    value,
    onChange,
    placeholder = 'Select...',
    searchPlaceholder = 'Search...',
    emptyText = 'No matches found',
    allowClear = false,
    disabled = false,
    className = '',
    triggerClassName = '',
    maxDropdownHeight = 280,
    onCreateNew,
    createNewLabel = (term: string) => `Create "${term}"`,
    renderOption,
    renderValue,
    id,
    ariaLabel,
}: ComboboxProps) {
    const [open, setOpen] = useState(false);
    const [search, setSearch] = useState('');
    const [activeIndex, setActiveIndex] = useState(0);
    const [mounted, setMounted] = useState(false);
    const [coords, setCoords] = useState({ top: 0, left: 0, width: 240, openAbove: false });

    const triggerRef = useRef<HTMLButtonElement>(null);
    const dropdownRef = useRef<HTMLDivElement>(null);
    const searchInputRef = useRef<HTMLInputElement>(null);

    useEffect(() => setMounted(true), []);

    const selectedOption = useMemo(() => options.find((opt) => opt.value === value), [options, value]);

    const filteredOptions = useMemo(() => {
        const q = search.trim().toLowerCase();
        if (!q) return options;
        return options.filter((opt) => {
            if (opt.isHeader) return false;
            return (
                opt.label.toLowerCase().includes(q) ||
                (opt.sublabel && opt.sublabel.toLowerCase().includes(q)) ||
                (opt.group && opt.group.toLowerCase().includes(q))
            );
        });
    }, [options, search]);

    const selectableIndices = useMemo(
        () =>
            filteredOptions.map((opt, idx) => (!opt.isHeader && !opt.disabled ? idx : -1)).filter((idx) => idx !== -1),
        [filteredOptions],
    );

    const updatePosition = useCallback(() => {
        const trigger = triggerRef.current;
        if (!trigger) return;
        const rect = trigger.getBoundingClientRect();
        const estimatedHeight = maxDropdownHeight + 52;
        const spaceBelow = window.innerHeight - rect.bottom;
        const openAbove = spaceBelow < estimatedHeight && rect.top > spaceBelow;
        setCoords({
            top: openAbove ? rect.top - 4 : rect.bottom + 4,
            left: Math.max(8, Math.min(rect.left, window.innerWidth - Math.max(rect.width, 220) - 8)),
            width: Math.max(rect.width, 220),
            openAbove,
        });
    }, [maxDropdownHeight]);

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
        const selectedIdx = filteredOptions.findIndex((opt) => opt.value === value && !opt.isHeader && !opt.disabled);
        setActiveIndex(selectedIdx >= 0 ? selectedIdx : (selectableIndices[0] ?? 0));
        const raf = requestAnimationFrame(() => searchInputRef.current?.focus());
        return () => cancelAnimationFrame(raf);
    }, [open]);

    useEffect(() => {
        if (!open) return;
        const onPointerDown = (e: MouseEvent) => {
            const target = e.target as Node;
            if (triggerRef.current?.contains(target) || dropdownRef.current?.contains(target)) return;
            setOpen(false);
        };
        document.addEventListener('mousedown', onPointerDown);
        return () => document.removeEventListener('mousedown', onPointerDown);
    }, [open]);

    const handleSelect = (opt: ComboboxOption) => {
        if (opt.isHeader || opt.disabled) return;
        onChange(opt.value);
        setOpen(false);
        triggerRef.current?.focus();
    };

    const handleKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
        if (e.key === 'Escape') {
            e.preventDefault();
            setOpen(false);
            triggerRef.current?.focus();
            return;
        }
        if (e.key === 'ArrowDown') {
            e.preventDefault();
            const currentPos = selectableIndices.indexOf(activeIndex);
            const nextPos = currentPos < selectableIndices.length - 1 ? currentPos + 1 : 0;
            if (selectableIndices[nextPos] !== undefined) setActiveIndex(selectableIndices[nextPos]);
            return;
        }
        if (e.key === 'ArrowUp') {
            e.preventDefault();
            const currentPos = selectableIndices.indexOf(activeIndex);
            const prevPos = currentPos > 0 ? currentPos - 1 : selectableIndices.length - 1;
            if (selectableIndices[prevPos] !== undefined) setActiveIndex(selectableIndices[prevPos]);
            return;
        }
        if (e.key === 'Enter') {
            e.preventDefault();
            const active = filteredOptions[activeIndex];
            if (active && !active.isHeader && !active.disabled) {
                handleSelect(active);
            } else if (onCreateNew && search.trim()) {
                onCreateNew(search.trim());
                setOpen(false);
            }
        }
    };

    const showCreate = Boolean(onCreateNew && search.trim().length > 0);
    const resolvedCreateLabel = typeof createNewLabel === 'function' ? createNewLabel(search.trim()) : createNewLabel;

    return (
        <div className={`relative inline-block w-full ${className}`}>
            <button
                ref={triggerRef}
                id={id}
                type="button"
                disabled={disabled}
                aria-haspopup="listbox"
                aria-expanded={open}
                aria-label={ariaLabel}
                title={selectedOption?.label}
                onClick={() => !disabled && setOpen((prev) => !prev)}
                className={`flex h-10 w-full items-center justify-between gap-2 rounded-lg border border-slate-200 bg-white px-3 text-left text-sm text-slate-900 transition-colors hover:border-slate-300 focus:border-[#2a9d8f] focus:ring-2 focus:ring-[#2a9d8f]/15 focus:outline-none disabled:cursor-not-allowed disabled:opacity-50 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-100 dark:hover:border-slate-600 ${triggerClassName}`}
            >
                <span className="min-w-0 flex-1 truncate">
                    {renderValue ? (
                        renderValue(selectedOption)
                    ) : selectedOption ? (
                        <span className="truncate font-medium">{selectedOption.label}</span>
                    ) : (
                        <span className="text-slate-400 dark:text-slate-500">{placeholder}</span>
                    )}
                </span>
                <span className="flex shrink-0 items-center gap-1">
                    {allowClear && value && !disabled && (
                        <span
                            role="button"
                            tabIndex={0}
                            aria-label="Clear selection"
                            onClick={(e) => {
                                e.stopPropagation();
                                onChange('');
                            }}
                            onKeyDown={(e) => {
                                if (e.key === 'Enter' || e.key === ' ') {
                                    e.preventDefault();
                                    e.stopPropagation();
                                    onChange('');
                                }
                            }}
                            className="rounded p-0.5 text-slate-400 hover:bg-slate-100 hover:text-slate-600 dark:hover:bg-slate-800 dark:hover:text-slate-200"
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
                        role="listbox"
                        style={{
                            position: 'fixed',
                            top: coords.openAbove ? undefined : coords.top,
                            bottom: coords.openAbove ? window.innerHeight - coords.top : undefined,
                            left: coords.left,
                            width: coords.width,
                        }}
                        className="z-[9999] overflow-hidden rounded-xl border border-slate-200 bg-white shadow-xl dark:border-slate-700 dark:bg-slate-900"
                    >
                        <div className="flex items-center gap-2 border-b border-slate-100 px-3 py-2 dark:border-slate-800">
                            <Search className="h-4 w-4 shrink-0 text-slate-400" />
                            <input
                                ref={searchInputRef}
                                type="text"
                                value={search}
                                onChange={(e) => {
                                    setSearch(e.target.value);
                                    setActiveIndex(0);
                                }}
                                onKeyDown={handleKeyDown}
                                placeholder={searchPlaceholder}
                                className="w-full bg-transparent text-sm text-slate-900 placeholder:text-slate-400 focus:outline-none dark:text-slate-100"
                            />
                            {search && (
                                <button
                                    type="button"
                                    onClick={() => setSearch('')}
                                    className="rounded p-0.5 text-slate-400 hover:text-slate-600 dark:hover:text-slate-200"
                                >
                                    <X className="h-3.5 w-3.5" />
                                </button>
                            )}
                        </div>

                        <div style={{ maxHeight: maxDropdownHeight }} className="overflow-y-auto p-1">
                            {filteredOptions.length === 0 ? (
                                <div className="px-3 py-6 text-center text-xs text-slate-400 dark:text-slate-500">
                                    {emptyText}
                                </div>
                            ) : (
                                filteredOptions.map((opt, idx) => {
                                    if (opt.isHeader) {
                                        return (
                                            <div
                                                key={`header-${opt.value}-${idx}`}
                                                className="px-2.5 pt-2.5 pb-1 text-[10px] font-semibold tracking-wider text-slate-400 uppercase dark:text-slate-500"
                                            >
                                                {opt.label}
                                            </div>
                                        );
                                    }

                                    const isSelected = opt.value === value;
                                    const isActive = idx === activeIndex;
                                    return (
                                        <button
                                            key={opt.value}
                                            type="button"
                                            role="option"
                                            aria-selected={isSelected}
                                            disabled={opt.disabled}
                                            onMouseEnter={() => setActiveIndex(idx)}
                                            onClick={() => handleSelect(opt)}
                                            style={
                                                opt.indent ? { paddingLeft: `${opt.indent * 12 + 10}px` } : undefined
                                            }
                                            className={`flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-2 text-left text-sm transition-colors ${
                                                isSelected
                                                    ? 'bg-emerald-50 font-medium text-emerald-700 dark:bg-emerald-950/50 dark:text-emerald-300'
                                                    : isActive
                                                      ? 'bg-slate-100 text-slate-900 dark:bg-slate-800 dark:text-slate-100'
                                                      : 'text-slate-700 hover:bg-slate-50 dark:text-slate-300 dark:hover:bg-slate-800/70'
                                            } ${opt.disabled ? 'cursor-not-allowed opacity-45' : 'cursor-pointer'}`}
                                        >
                                            <div className="min-w-0 flex-1">
                                                {renderOption ? (
                                                    renderOption(opt, isSelected)
                                                ) : (
                                                    <>
                                                        <div className="truncate">{opt.label}</div>
                                                        {opt.sublabel && (
                                                            <div className="truncate text-xs text-slate-400 dark:text-slate-500">
                                                                {opt.sublabel}
                                                            </div>
                                                        )}
                                                    </>
                                                )}
                                            </div>
                                            {isSelected && <Check className="h-4 w-4 shrink-0 text-emerald-600" />}
                                        </button>
                                    );
                                })
                            )}
                        </div>

                        {showCreate && onCreateNew && (
                            <div className="border-t border-slate-100 p-1 dark:border-slate-800">
                                <button
                                    type="button"
                                    onClick={() => {
                                        onCreateNew(search.trim());
                                        setOpen(false);
                                    }}
                                    className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left text-sm font-medium text-[#2a9d8f] transition-colors hover:bg-emerald-50 dark:hover:bg-emerald-950/40"
                                >
                                    <Plus className="h-4 w-4 shrink-0" />
                                    <span className="truncate">{resolvedCreateLabel}</span>
                                </button>
                            </div>
                        )}
                    </div>,
                    document.body,
                )}
        </div>
    );
}
