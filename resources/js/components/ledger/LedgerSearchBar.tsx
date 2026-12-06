import { ChevronDown, Filter, LayoutGrid, List, Search, X } from 'lucide-react';
import { type RefObject, useEffect, useRef, useState } from 'react';

export interface FilterChip {
    id: string;
    label: string;
    group?: string;
}

interface LedgerSearchBarProps {
    transactionCount: number;
    searchQuery: string;
    onSearchChange: (query: string) => void;
    searchInputRef?: RefObject<HTMLInputElement | null>;
    allCollapsed: boolean;
    onToggleCollapse: () => void;
    showCollapseToggle?: boolean;
    onToggleFilters: () => void;
    hasActiveFilters: boolean;
    filterChips?: FilterChip[];
    onRemoveChip?: (chipId: string) => void;
    onClearAll?: () => void;
}

const MAX_VISIBLE_LINES = 4;
const LINE_HEIGHT = 32;

export default function LedgerSearchBar({
    transactionCount,
    searchQuery,
    onSearchChange,
    searchInputRef,
    allCollapsed,
    onToggleCollapse,
    showCollapseToggle = true,
    onToggleFilters,
    hasActiveFilters,
    filterChips = [],
    onRemoveChip,
    onClearAll,
}: LedgerSearchBarProps) {
    const [expanded, setExpanded] = useState(false);
    const chipsRef = useRef<HTMLDivElement>(null);
    const [isOverflowing, setIsOverflowing] = useState(false);

    const hasChips = filterChips.length > 0;

    useEffect(() => {
        if (!chipsRef.current) return;
        setIsOverflowing(chipsRef.current.scrollHeight > LINE_HEIGHT + 4);
    }, [filterChips]);

    const chipsMaxHeight = expanded ? MAX_VISIBLE_LINES * LINE_HEIGHT : LINE_HEIGHT;

    if (!hasChips) {
        return (
            <div className="flex items-center gap-2 border-b border-slate-200 px-4 py-2 sm:px-5 dark:border-slate-700">
                <div className="relative flex-1">
                    <Search className="pointer-events-none absolute top-1/2 left-3 h-3.5 w-3.5 -translate-y-1/2 text-slate-400 dark:text-slate-500" />
                    <input
                        ref={searchInputRef}
                        type="text"
                        value={searchQuery}
                        onChange={(e) => onSearchChange(e.target.value)}
                        data-testid="search-input"
                        placeholder={`Filter ${transactionCount} transaction${transactionCount !== 1 ? 's' : ''}… (press /)`}
                        className="w-full rounded-lg border border-slate-200 bg-slate-50 py-1.5 pr-3 pl-9 text-sm text-slate-800 placeholder-slate-400 transition-colors focus:border-[var(--color-app-header-teal)] focus:ring-1 focus:ring-[var(--color-app-header-teal)] focus:outline-none sm:text-[13px] dark:border-slate-700 dark:bg-slate-800 dark:text-slate-100 dark:placeholder-slate-500"
                    />
                </div>

                {showCollapseToggle && <ViewToggle allCollapsed={allCollapsed} onToggleCollapse={onToggleCollapse} />}
                <FilterButton onToggle={onToggleFilters} active={hasActiveFilters} />
            </div>
        );
    }

    return (
        <div className="border-b border-slate-200 dark:border-slate-700">
            <div className="flex items-start gap-2 px-4 py-2 sm:px-5">
                <div className="flex h-8 shrink-0 items-center">
                    <Search className="h-3.5 w-3.5 text-slate-400 dark:text-slate-500" />
                </div>

                <div className="min-w-0 flex-1">
                    <div
                        ref={chipsRef}
                        className="flex flex-wrap items-center gap-1.5 overflow-hidden transition-all duration-200"
                        style={{ maxHeight: chipsMaxHeight, overflowY: expanded ? 'auto' : 'hidden' }}
                    >
                        {filterChips.map((chip) => (
                            <span
                                key={chip.id}
                                data-testid={`filter-chip-${chip.id}`}
                                className="inline-flex items-center gap-1 rounded-full border border-teal-200 bg-teal-50 px-2 py-0.5 text-[11px] font-medium whitespace-nowrap text-[var(--color-app-header-teal)] dark:border-teal-800 dark:bg-teal-950/60 dark:text-teal-300"
                            >
                                {chip.label}
                                {onRemoveChip && (
                                    <button
                                        type="button"
                                        onClick={() => onRemoveChip(chip.id)}
                                        aria-label={`Remove ${chip.label}`}
                                        className="flex h-3.5 w-3.5 cursor-pointer items-center justify-center rounded-full text-teal-600/70 transition-colors hover:bg-teal-200/70 hover:text-teal-900 dark:text-teal-400 dark:hover:bg-teal-900/60"
                                    >
                                        <X className="h-2.5 w-2.5" />
                                    </button>
                                )}
                            </span>
                        ))}

                        <input
                            ref={searchInputRef}
                            type="text"
                            value={searchQuery}
                            onChange={(e) => onSearchChange(e.target.value)}
                            data-testid="search-input"
                            placeholder={`Filter ${transactionCount} transaction${transactionCount !== 1 ? 's' : ''}…`}
                            className="min-w-[120px] flex-1 bg-transparent py-0.5 text-sm text-slate-800 placeholder-slate-400 focus:outline-none sm:text-[13px] dark:text-slate-100 dark:placeholder-slate-500"
                        />
                    </div>
                </div>

                {isOverflowing && (
                    <button
                        type="button"
                        onClick={() => setExpanded((prev) => !prev)}
                        className="flex h-8 w-6 cursor-pointer items-center justify-center text-slate-400 hover:text-slate-600 dark:text-slate-500 dark:hover:text-slate-300"
                        title={expanded ? 'Collapse filters' : 'Expand filters'}
                    >
                        <ChevronDown className={`h-3.5 w-3.5 transition-transform ${expanded ? 'rotate-180' : ''}`} />
                    </button>
                )}

                {onClearAll && (
                    <div className="flex h-8 shrink-0 items-center">
                        <button
                            type="button"
                            onClick={onClearAll}
                            data-testid="ledger-clear-all"
                            className="cursor-pointer px-2 text-[11px] font-semibold whitespace-nowrap text-[var(--color-app-header-teal)] transition-colors hover:text-[#248f82] dark:text-teal-400"
                        >
                            Clear all
                        </button>
                    </div>
                )}

                <div className="flex h-8 shrink-0 items-center gap-1.5">
                    {showCollapseToggle && (
                        <ViewToggle allCollapsed={allCollapsed} onToggleCollapse={onToggleCollapse} />
                    )}
                    <FilterButton onToggle={onToggleFilters} active={hasActiveFilters} />
                </div>
            </div>
        </div>
    );
}

function ViewToggle({ allCollapsed, onToggleCollapse }: { allCollapsed: boolean; onToggleCollapse: () => void }) {
    return (
        <div className="inline-flex items-center rounded-lg border border-slate-200 bg-slate-50 p-0.5 dark:border-slate-700 dark:bg-slate-800">
            <button
                type="button"
                onClick={() => {
                    if (allCollapsed) onToggleCollapse();
                }}
                title="Expand all account groups"
                aria-label="Expand all account groups"
                className={`flex h-7 w-7 cursor-pointer items-center justify-center rounded-md transition-colors ${
                    !allCollapsed
                        ? 'bg-white text-slate-800 shadow-2xs dark:bg-slate-700 dark:text-slate-100'
                        : 'text-slate-400 hover:text-slate-600 dark:text-slate-500 dark:hover:text-slate-300'
                }`}
            >
                <List className="h-3.5 w-3.5" />
            </button>
            <button
                type="button"
                onClick={() => {
                    if (!allCollapsed) onToggleCollapse();
                }}
                title="Collapse all (balances overview)"
                aria-label="Collapse all (balances overview)"
                className={`flex h-7 w-7 cursor-pointer items-center justify-center rounded-md transition-colors ${
                    allCollapsed
                        ? 'bg-white text-slate-800 shadow-2xs dark:bg-slate-700 dark:text-slate-100'
                        : 'text-slate-400 hover:text-slate-600 dark:text-slate-500 dark:hover:text-slate-300'
                }`}
            >
                <LayoutGrid className="h-3.5 w-3.5" />
            </button>
        </div>
    );
}

function FilterButton({ onToggle, active }: { onToggle: () => void; active: boolean }) {
    return (
        <button
            type="button"
            onClick={onToggle}
            data-testid="toggle-filters-btn"
            title="Filter transactions"
            aria-label="Filter transactions"
            className={`relative flex h-8 w-8 shrink-0 cursor-pointer items-center justify-center rounded-lg border transition-colors ${
                active
                    ? 'border-teal-300 bg-teal-50 text-[var(--color-app-header-teal)] dark:border-teal-700 dark:bg-teal-950/50 dark:text-teal-300'
                    : 'border-slate-200 bg-white text-slate-500 hover:bg-slate-50 hover:text-slate-700 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-400 dark:hover:bg-slate-700'
            }`}
        >
            <Filter className="h-3.5 w-3.5" />
            {active && (
                <span className="absolute -top-0.5 -right-0.5 h-2 w-2 rounded-full bg-[var(--color-app-header-teal)]" />
            )}
        </button>
    );
}
