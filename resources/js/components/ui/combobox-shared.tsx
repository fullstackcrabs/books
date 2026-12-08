import { Fragment, useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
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

type OptionEntry = {
    kind: 'option';
    id: string;
    option: ComboboxOption;
    groupLabel?: string;
};

type CreateEntry = {
    kind: 'create';
    id: string;
    label: string;
    searchTerm: string;
};

type ListEntry = OptionEntry | CreateEntry;

type OptionGroup = {
    key: string;
    label?: string;
    headerId?: string;
    entries: OptionEntry[];
};

type Position = {
    top?: number;
    bottom?: number;
    left: number;
    width: number;
    listMaxHeight: number;
};

function optionMatches(option: ComboboxOption, query: string): boolean {
    if (!query) return true;
    return (
        option.label.toLowerCase().includes(query) ||
        Boolean(option.sublabel?.toLowerCase().includes(query)) ||
        Boolean(option.group?.toLowerCase().includes(query))
    );
}

function prepareOptionGroups(options: ComboboxOption[], search: string, idBase: string): OptionGroup[] {
    const query = search.trim().toLowerCase();
    const groups: OptionGroup[] = [];
    let explicitGroup: string | undefined;

    options.forEach((option, originalIndex) => {
        if (option.isHeader) {
            explicitGroup = option.label;
            return;
        }
        if (!optionMatches(option, query)) return;

        const groupLabel = option.group ?? explicitGroup;
        const entry: OptionEntry = {
            kind: 'option',
            id: `${idBase}-option-${originalIndex}`,
            option,
            groupLabel,
        };
        const groupKey = groupLabel ?? '__ungrouped__';
        let group = groups[groups.length - 1]?.label === groupLabel ? groups[groups.length - 1] : undefined;
        if (!group) {
            group = {
                key: `${groupKey}-${groups.length}`,
                label: groupLabel,
                headerId: groupLabel ? `${idBase}-group-${groups.length}` : undefined,
                entries: [],
            };
            groups.push(group);
        }
        group.entries.push(entry);
    });

    return groups;
}

function flattenOptions(groups: OptionGroup[]): OptionEntry[] {
    return groups.flatMap((group) => group.entries);
}

function isFocusable(element: Element): element is HTMLElement {
    if (!(element instanceof HTMLElement)) return false;
    if (element.tabIndex < 0) return false;
    if (
        element instanceof HTMLButtonElement ||
        element instanceof HTMLInputElement ||
        element instanceof HTMLSelectElement
    ) {
        if (element.disabled) return false;
    }
    const style = window.getComputedStyle(element);
    return style.display !== 'none' && style.visibility !== 'hidden';
}

function focusRelativeTo(anchor: HTMLElement, direction: 1 | -1) {
    const selector = ['a[href]', 'button', 'input', 'select', 'textarea', '[tabindex]'].join(',');
    const focusable = Array.from(document.querySelectorAll(selector)).filter(isFocusable);
    const index = focusable.indexOf(anchor);
    const target = focusable[index + direction];
    if (target) target.focus();
}

export interface ComboboxBaseProps {
    options: ComboboxOption[];
    multiple?: boolean;
    selectedValues: string[];
    showSummaryWhenEmpty?: boolean;
    onActivateOption: (option: ComboboxOption) => void;
    summary: ReactNode;
    placeholder: ReactNode;
    triggerTitle?: string;
    searchPlaceholder?: string;
    emptyText?: string;
    disabled?: boolean;
    className?: string;
    triggerClassName?: string;
    maxDropdownHeight?: number;
    onCreateNew?: (searchTerm: string) => void;
    createNewLabel?: string | ((searchTerm: string) => string);
    renderOption?: (option: ComboboxOption, isSelected: boolean) => ReactNode;
    id?: string;
    ariaLabel?: string;
    ariaLabelledBy?: string;
    showClear?: boolean;
    clearLabel?: string;
    onClear?: () => void;
}

export function ComboboxBase({
    options,
    multiple = false,
    selectedValues,
    showSummaryWhenEmpty = false,
    onActivateOption,
    summary,
    placeholder,
    triggerTitle,
    searchPlaceholder = 'Search...',
    emptyText = 'No matches found',
    disabled = false,
    className = '',
    triggerClassName = '',
    maxDropdownHeight = 280,
    onCreateNew,
    createNewLabel = (term: string) => `Create "${term}"`,
    renderOption,
    id,
    ariaLabel,
    ariaLabelledBy,
    showClear = false,
    clearLabel = 'Clear selection',
    onClear,
}: ComboboxBaseProps) {
    const generatedId = useId().replace(/:/g, '');
    const triggerId = id ?? `${generatedId}-trigger`;
    const valueId = `${generatedId}-value`;
    const listboxId = `${generatedId}-listbox`;
    const [open, setOpen] = useState(false);
    const [search, setSearch] = useState('');
    const [activeId, setActiveId] = useState<string | null>(null);
    const [mounted, setMounted] = useState(false);
    const [position, setPosition] = useState<Position>({ left: 8, width: 240, listMaxHeight: maxDropdownHeight });

    const triggerRef = useRef<HTMLButtonElement>(null);
    const popupRef = useRef<HTMLDivElement>(null);
    const searchInputRef = useRef<HTMLInputElement>(null);

    useEffect(() => setMounted(true), []);

    const selectedSet = useMemo(() => new Set(selectedValues), [selectedValues]);
    const groups = useMemo(() => prepareOptionGroups(options, search, generatedId), [options, search, generatedId]);
    const optionEntries = useMemo(() => flattenOptions(groups), [groups]);
    const trimmedSearch = search.trim();
    const showCreate = Boolean(onCreateNew && trimmedSearch.length > 0);
    const resolvedCreateLabel = typeof createNewLabel === 'function' ? createNewLabel(trimmedSearch) : createNewLabel;

    const navigableEntries = useMemo<ListEntry[]>(() => {
        const entries: ListEntry[] = optionEntries.filter((entry) => !entry.option.disabled);
        if (showCreate) {
            entries.push({
                kind: 'create',
                id: `${generatedId}-create`,
                label: resolvedCreateLabel,
                searchTerm: trimmedSearch,
            });
        }
        return entries;
    }, [optionEntries, showCreate, generatedId, resolvedCreateLabel, trimmedSearch]);

    const activeEntry = useMemo(
        () => navigableEntries.find((entry) => entry.id === activeId) ?? null,
        [navigableEntries, activeId],
    );

    const updatePosition = useCallback(() => {
        const trigger = triggerRef.current;
        if (!trigger) return;
        const rect = trigger.getBoundingClientRect();
        const chromeHeight = 52;
        const viewportWidth = window.innerWidth;
        const width = Math.min(Math.max(rect.width, 220), Math.max(180, viewportWidth - 16));
        const left = Math.max(8, Math.min(rect.left, viewportWidth - width - 8));
        const spaceBelow = window.innerHeight - rect.bottom - 8;
        const spaceAbove = rect.top - 8;
        const openAbove = spaceBelow < Math.min(maxDropdownHeight + chromeHeight, 220) && spaceAbove > spaceBelow;
        const available = Math.max(openAbove ? spaceAbove : spaceBelow, 120);
        const listMaxHeight = Math.max(96, Math.min(maxDropdownHeight, available - chromeHeight));
        setPosition({
            top: openAbove ? undefined : rect.bottom + 4,
            bottom: openAbove ? window.innerHeight - rect.top + 4 : undefined,
            left,
            width,
            listMaxHeight,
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
            setActiveId(null);
            return;
        }
        const selectedIndex = navigableEntries.findIndex(
            (entry) => entry.kind === 'option' && selectedSet.has(entry.option.value),
        );
        setActiveId((current) =>
            current && navigableEntries.some((entry) => entry.id === current)
                ? current
                : (navigableEntries[selectedIndex >= 0 ? selectedIndex : 0]?.id ?? null),
        );
        const raf = requestAnimationFrame(() => searchInputRef.current?.focus());
        return () => cancelAnimationFrame(raf);
    }, [open]);

    useEffect(() => {
        if (!open) return;
        if (navigableEntries.length === 0) {
            if (activeId !== null) setActiveId(null);
            return;
        }
        if (!activeId || !navigableEntries.some((entry) => entry.id === activeId)) {
            setActiveId(navigableEntries[0].id);
        }
    }, [open, navigableEntries, activeId]);

    useEffect(() => {
        if (!open || !activeId) return;
        document.getElementById(activeId)?.scrollIntoView({ block: 'nearest' });
    }, [open, activeId]);

    useEffect(() => {
        if (!open) return;
        const onPointerDown = (event: MouseEvent) => {
            const target = event.target as Node;
            if (triggerRef.current?.contains(target) || popupRef.current?.contains(target)) return;
            setOpen(false);
        };
        document.addEventListener('mousedown', onPointerDown);
        return () => document.removeEventListener('mousedown', onPointerDown);
    }, [open]);

    const closeAndFocusTrigger = useCallback(() => {
        setOpen(false);
        requestAnimationFrame(() => triggerRef.current?.focus());
    }, []);

    const activateEntry = useCallback(
        (entry: ListEntry) => {
            if (entry.kind === 'create') {
                onCreateNew?.(entry.searchTerm);
                closeAndFocusTrigger();
                return;
            }
            if (entry.option.disabled || entry.option.isHeader) return;
            onActivateOption(entry.option);
            if (!multiple) closeAndFocusTrigger();
        },
        [closeAndFocusTrigger, multiple, onActivateOption, onCreateNew],
    );

    const moveActive = useCallback(
        (offset: number) => {
            if (navigableEntries.length === 0) return;
            const currentIndex = Math.max(
                0,
                navigableEntries.findIndex((entry) => entry.id === activeId),
            );
            const nextIndex = (currentIndex + offset + navigableEntries.length) % navigableEntries.length;
            setActiveId(navigableEntries[nextIndex].id);
        },
        [activeId, navigableEntries],
    );

    const moveActiveTo = useCallback(
        (index: number) => {
            if (navigableEntries.length === 0) return;
            const clamped = Math.max(0, Math.min(index, navigableEntries.length - 1));
            setActiveId(navigableEntries[clamped].id);
        },
        [navigableEntries],
    );

    const handleSearchKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
        if (
            ['Escape', 'ArrowDown', 'ArrowUp', 'Home', 'End', 'PageDown', 'PageUp', 'Enter', 'Tab'].includes(event.key)
        ) {
            event.stopPropagation();
        }
        if (event.key === 'Escape') {
            event.preventDefault();
            closeAndFocusTrigger();
            return;
        }
        if (event.key === 'ArrowDown') {
            event.preventDefault();
            moveActive(1);
            return;
        }
        if (event.key === 'ArrowUp') {
            event.preventDefault();
            moveActive(-1);
            return;
        }
        if (event.key === 'Home') {
            event.preventDefault();
            moveActiveTo(0);
            return;
        }
        if (event.key === 'End') {
            event.preventDefault();
            moveActiveTo(navigableEntries.length - 1);
            return;
        }
        if (event.key === 'PageDown') {
            event.preventDefault();
            moveActive(10);
            return;
        }
        if (event.key === 'PageUp') {
            event.preventDefault();
            moveActive(-10);
            return;
        }
        if (event.key === 'Enter') {
            event.preventDefault();
            if (activeEntry) activateEntry(activeEntry);
            return;
        }
        if (event.key === ' ' && search.trim() === '') {
            event.preventDefault();
            event.stopPropagation();
            if (activeEntry) activateEntry(activeEntry);
            return;
        }
        if (event.key === 'Tab') {
            event.preventDefault();
            const direction = event.shiftKey ? -1 : 1;
            const trigger = triggerRef.current;
            setOpen(false);
            requestAnimationFrame(() => {
                if (trigger) focusRelativeTo(trigger, direction);
            });
        }
    };

    const handleTriggerKeyDown = (event: KeyboardEvent<HTMLButtonElement>) => {
        if (disabled) return;
        if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
            event.preventDefault();
            setOpen(true);
        }
    };

    const hasValue = selectedValues.length > 0;
    const showClearControl = Boolean(showClear && hasValue && !disabled && onClear);
    const hasHeightOverride = /(^|\s)h-/.test(triggerClassName);
    const hasPaddingXOverride = /(^|\s)px-/.test(triggerClassName);
    const hasTextSizeOverride = /(^|\s)text-(xs|sm|base|lg|xl|\[)/.test(triggerClassName);

    const renderEntryContent = (entry: ListEntry) => {
        if (entry.kind === 'create') {
            return (
                <>
                    <Plus className="h-4 w-4 shrink-0" />
                    <span className="truncate">{entry.label}</span>
                </>
            );
        }
        const option = entry.option;
        const isSelected = selectedSet.has(option.value);
        return (
            <>
                <div className="min-w-0 flex-1">
                    {renderOption ? (
                        renderOption(option, isSelected)
                    ) : (
                        <>
                            <div className="truncate">{option.label}</div>
                            {option.sublabel && (
                                <div className="truncate text-xs text-slate-400 dark:text-slate-500">
                                    {option.sublabel}
                                </div>
                            )}
                        </>
                    )}
                </div>
                {!renderOption && isSelected && <Check className="h-4 w-4 shrink-0 text-emerald-600" />}
            </>
        );
    };

    const renderOptionEntry = (entry: ListEntry) => {
        const isActive = activeId === entry.id;
        if (entry.kind === 'create') {
            return (
                <div
                    key={entry.id}
                    id={entry.id}
                    role="option"
                    aria-selected={false}
                    onMouseEnter={() => setActiveId(entry.id)}
                    onMouseDown={(event) => event.preventDefault()}
                    onClick={() => activateEntry(entry)}
                    className={`flex w-full cursor-pointer items-center gap-2 rounded-lg px-2.5 py-2.5 text-left text-sm font-medium sm:py-2 text-[#2a9d8f] transition-colors hover:bg-emerald-50 dark:hover:bg-emerald-950/40 ${
                        isActive ? 'bg-emerald-50 ring-1 ring-[#2a9d8f]/30 ring-inset dark:bg-emerald-950/40' : ''
                    }`}
                >
                    {renderEntryContent(entry)}
                </div>
            );
        }

        const option = entry.option;
        const isSelected = selectedSet.has(option.value);
        return (
            <div
                key={entry.id}
                id={entry.id}
                role="option"
                aria-selected={isSelected}
                aria-disabled={option.disabled || undefined}
                onMouseEnter={() => {
                    if (!option.disabled) setActiveId(entry.id);
                }}
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => activateEntry(entry)}
                style={option.indent ? { paddingLeft: `${option.indent * 12 + 10}px` } : undefined}
                className={`flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-2.5 text-left text-sm transition-colors sm:py-2 ${
                    isSelected
                        ? 'bg-emerald-50 font-medium text-emerald-700 dark:bg-emerald-950/50 dark:text-emerald-300'
                        : isActive
                          ? 'bg-slate-100 text-slate-900 dark:bg-slate-800 dark:text-slate-100'
                          : 'text-slate-700 hover:bg-slate-50 dark:text-slate-300 dark:hover:bg-slate-800/70'
                } ${isActive ? 'ring-1 ring-slate-300 ring-inset dark:ring-slate-600' : ''} ${
                    option.disabled ? 'cursor-not-allowed opacity-45' : 'cursor-pointer'
                }`}
            >
                {renderEntryContent(entry)}
            </div>
        );
    };

    return (
        <div className={`relative inline-block w-full ${className}`}>
            <div className="relative w-full">
                <button
                    ref={triggerRef}
                    id={triggerId}
                    type="button"
                    disabled={disabled}
                    aria-haspopup="listbox"
                    aria-expanded={open}
                    aria-controls={listboxId}
                    aria-label={
                        ariaLabel
                            ? triggerTitle
                                ? `${ariaLabel}, current value ${triggerTitle}`
                                : ariaLabel
                            : undefined
                    }
                    aria-labelledby={
                        ariaLabel ? undefined : ariaLabelledBy ? `${ariaLabelledBy} ${valueId}` : undefined
                    }
                    title={triggerTitle}
                    style={showClearControl ? { paddingRight: '3rem' } : undefined}
                    onClick={() => !disabled && setOpen((previous) => !previous)}
                    onKeyDown={handleTriggerKeyDown}
                    className={`flex ${hasHeightOverride ? '' : 'h-10'} w-full items-center justify-between gap-2 rounded-lg border border-slate-200 bg-white ${hasPaddingXOverride ? '' : 'px-3'} text-left ${hasTextSizeOverride ? '' : 'text-sm'} text-slate-900 transition-colors hover:border-slate-300 focus:border-[#2a9d8f] focus:ring-2 focus:ring-[#2a9d8f]/15 focus:outline-none disabled:cursor-not-allowed disabled:opacity-50 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-100 dark:hover:border-slate-600 ${triggerClassName}`}
                >
                    <span id={valueId} className="min-w-0 flex-1 truncate">
                        {hasValue || showSummaryWhenEmpty ? summary : placeholder}
                    </span>
                    <ChevronDown
                        className={`h-4 w-4 shrink-0 text-slate-400 transition-transform ${open ? 'rotate-180' : ''}`}
                    />
                </button>
                {showClearControl && (
                    <button
                        type="button"
                        aria-label={clearLabel}
                        onClick={(event) => {
                            event.stopPropagation();
                            onClear?.();
                            requestAnimationFrame(() => triggerRef.current?.focus());
                        }}
                        className="absolute top-1/2 right-8 flex h-5 w-5 -translate-y-1/2 items-center justify-center rounded text-slate-400 hover:bg-slate-100 hover:text-slate-600 focus:outline-2 focus:outline-offset-1 focus:outline-[#2a9d8f] dark:hover:bg-slate-800 dark:hover:text-slate-200"
                    >
                        <X className="h-3.5 w-3.5" />
                    </button>
                )}
            </div>

            {mounted &&
                open &&
                createPortal(
                    <div
                        ref={popupRef}
                        data-combobox-popup
                        style={{
                            position: 'fixed',
                            top: position.top,
                            bottom: position.bottom,
                            left: position.left,
                            width: position.width,
                        }}
                        className="z-[9999] overflow-hidden rounded-xl border border-slate-200 bg-white shadow-xl dark:border-slate-700 dark:bg-slate-900"
                    >
                        <div className="flex items-center gap-2 border-b border-slate-100 px-3 py-2 dark:border-slate-800">
                            <Search className="h-4 w-4 shrink-0 text-slate-400" />
                            <input
                                ref={searchInputRef}
                                type="text"
                                role="combobox"
                                aria-autocomplete="list"
                                aria-expanded="true"
                                aria-controls={listboxId}
                                aria-activedescendant={activeEntry?.id ?? undefined}
                                aria-label={ariaLabel ? `Search ${ariaLabel}` : searchPlaceholder}
                                value={search}
                                onChange={(event) => {
                                    setSearch(event.target.value);
                                    setActiveId(null);
                                }}
                                onKeyDown={handleSearchKeyDown}
                                placeholder={searchPlaceholder}
                                className="w-full bg-transparent text-sm text-slate-900 placeholder:text-slate-400 focus:outline-none dark:text-slate-100"
                            />
                            {search && (
                                <button
                                    type="button"
                                    tabIndex={-1}
                                    aria-label="Clear search"
                                    onClick={() => {
                                        setSearch('');
                                        setActiveId(null);
                                        searchInputRef.current?.focus();
                                    }}
                                    className="rounded p-0.5 text-slate-400 hover:text-slate-600 dark:hover:text-slate-200"
                                >
                                    <X className="h-3.5 w-3.5" />
                                </button>
                            )}
                        </div>

                        {optionEntries.length === 0 && !showCreate && (
                            <div className="px-3 py-6 text-center text-xs text-slate-400 dark:text-slate-500">
                                {emptyText}
                            </div>
                        )}
                        <div
                            id={listboxId}
                            role="listbox"
                            aria-multiselectable={multiple || undefined}
                            aria-labelledby={ariaLabelledBy}
                            aria-label={!ariaLabelledBy ? (ariaLabel ? `${ariaLabel} options` : 'Options') : undefined}
                            style={{ maxHeight: position.listMaxHeight }}
                            className={`overflow-y-auto ${optionEntries.length === 0 && !showCreate ? 'p-0' : 'p-1'}`}
                        >
                            {groups.map((group) => {
                                const content = group.entries.map((entry) => renderOptionEntry(entry));
                                if (!group.label) return <Fragment key={group.key}>{content}</Fragment>;
                                return (
                                    <div key={group.key} role="group" aria-labelledby={group.headerId}>
                                        <div
                                            id={group.headerId}
                                            className="px-2.5 pt-2.5 pb-1 text-[10px] font-semibold tracking-wider text-slate-400 uppercase dark:text-slate-500"
                                        >
                                            {group.label}
                                        </div>
                                        {content}
                                    </div>
                                );
                            })}
                            {showCreate &&
                                renderOptionEntry({
                                    kind: 'create',
                                    id: `${generatedId}-create`,
                                    label: resolvedCreateLabel,
                                    searchTerm: trimmedSearch,
                                })}
                        </div>
                    </div>,
                    document.body,
                )}
        </div>
    );
}
