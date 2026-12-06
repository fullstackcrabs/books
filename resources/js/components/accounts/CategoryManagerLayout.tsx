import { Link } from '@inertiajs/react';
import React, { useEffect, useRef, useState } from 'react';
import { FilterChips, FilterDrawer, type FilterState } from './FilterPanel';

interface CategoryManagerLayoutProps {
    children: React.ReactNode;
    sidePanel?: React.ReactNode;
    /** "empty" = Filter by Type (hidden on mobile), "view" = detail, "form" = create/edit */
    sidePanelMode?: 'empty' | 'view' | 'form';
    onMobilePanelClose?: () => void;
    backHref?: string;
    searchValue?: string;
    onSearchChange?: (value: string) => void;
    showNewButton?: boolean;
    readOnlyLabel?: string | null;
    onNewClick?: () => void;
    onImportClick?: () => void;
    onUseTemplateClick?: () => void;
    filters: FilterState;
    onFiltersChange: (filters: FilterState) => void;
    onClearAll?: () => void;
    availableSubtypes: string[];
}

const NewCategoryDropdown: React.FC<{
    onNewClick?: () => void;
    onImportClick?: () => void;
    onUseTemplateClick?: () => void;
}> = ({ onNewClick, onImportClick, onUseTemplateClick }) => {
    const [open, setOpen] = useState(false);
    const ref = useRef<HTMLDivElement>(null);

    useEffect(() => {
        const handleClickOutside = (e: MouseEvent) => {
            if (ref.current && !ref.current.contains(e.target as Node)) {
                setOpen(false);
            }
        };
        document.addEventListener('mousedown', handleClickOutside);
        return () => document.removeEventListener('mousedown', handleClickOutside);
    }, []);

    return (
        <div ref={ref} className="relative">
            <div className="inline-flex shrink-0 items-stretch rounded-full bg-teal-600 shadow-md shadow-teal-600/25">
                <button
                    type="button"
                    aria-label="New Category"
                    className="inline-flex min-h-11 cursor-pointer items-center justify-center gap-2 whitespace-nowrap rounded-l-full px-3 text-sm font-semibold text-white transition-colors hover:bg-teal-700 sm:pr-3 sm:pl-5"
                    onClick={onNewClick}
                >
                    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.5">
                        <line x1="12" y1="5" x2="12" y2="19" />
                        <line x1="5" y1="12" x2="19" y2="12" />
                    </svg>
                    <span className="hidden sm:inline">New Category</span>
                </button>
                <div className="my-1.5 w-px bg-teal-500/50" />
                <button
                    type="button"
                    aria-label="More category options"
                    aria-expanded={open}
                    aria-haspopup="menu"
                    className="inline-flex min-h-11 cursor-pointer items-center rounded-r-full px-3 text-white transition-colors hover:bg-teal-700"
                    onClick={() => setOpen(!open)}
                >
                    <svg
                        width="12"
                        height="12"
                        viewBox="0 0 24 24"
                        fill="none"
                        stroke="currentColor"
                        strokeWidth="2.5"
                        className="opacity-80"
                    >
                        <path d={open ? 'M18 15l-6-6-6 6' : 'M6 9l6 6 6-6'} />
                    </svg>
                </button>
            </div>

            {open && (
                <div
                    role="menu"
                    className="absolute top-full right-0 z-50 mt-2 min-w-[200px] overflow-hidden rounded-xl border border-gray-100 bg-white shadow-lg shadow-black/10 dark:border-slate-700 dark:bg-slate-800"
                >
                    <button
                        type="button"
                        role="menuitem"
                        className="flex w-full cursor-pointer items-center gap-2.5 px-4 py-3 text-left text-sm text-slate-700 transition-colors hover:bg-gray-50 dark:text-slate-200 dark:hover:bg-slate-700"
                        onClick={() => {
                            setOpen(false);
                            onImportClick?.();
                        }}
                    >
                        <svg
                            width="16"
                            height="16"
                            viewBox="0 0 24 24"
                            fill="none"
                            stroke="currentColor"
                            strokeWidth="2"
                            className="text-slate-400"
                        >
                            <path d="M21 15v4a2 2 0 01-2 2H5a2 2 0 01-2-2v-4" />
                            <polyline points="17 8 12 3 7 8" />
                            <line x1="12" y1="3" x2="12" y2="15" />
                        </svg>
                        Import Categories…
                    </button>
                    <button
                        type="button"
                        role="menuitem"
                        className="flex w-full cursor-pointer items-center gap-2.5 border-t border-gray-100 px-4 py-3 text-left text-sm text-slate-700 transition-colors hover:bg-gray-50 dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-700"
                        onClick={() => {
                            setOpen(false);
                            onUseTemplateClick?.();
                        }}
                    >
                        <svg
                            width="16"
                            height="16"
                            viewBox="0 0 24 24"
                            fill="none"
                            stroke="currentColor"
                            strokeWidth="2"
                            className="text-slate-400"
                        >
                            <path d="M3 3h18v4H3zM3 10h18v4H3zM3 17h18v4H3z" />
                        </svg>
                        Apply a template…
                    </button>
                </div>
            )}
        </div>
    );
};

export const CategoryManagerLayout: React.FC<CategoryManagerLayoutProps> = ({
    children,
    sidePanel,
    sidePanelMode = 'empty',
    onMobilePanelClose,
    backHref = '/',
    searchValue,
    onSearchChange,
    showNewButton = true,
    readOnlyLabel,
    onNewClick,
    onImportClick,
    onUseTemplateClick,
    filters,
    onFiltersChange,
    onClearAll,
    availableSubtypes,
}) => {
    const showMobilePanel = sidePanelMode === 'view' || sidePanelMode === 'form';
    const [filterOpen, setFilterOpen] = useState(false);
    const filterBtnRef = useRef<HTMLButtonElement>(null);

    const isDefaultStatus = filters.status.length === 1 && filters.status[0] === 'active';
    const hasActiveFilters =
        !isDefaultStatus || filters.types.length > 0 || filters.subtypes.length > 0 || Boolean(searchValue?.trim());

    const clearAll = () => {
        if (onClearAll) {
            onClearAll();
            return;
        }
        onFiltersChange({ status: ['active'], types: [], subtypes: [] });
    };

    return (
        <div className="app-page-bg flex h-full flex-col overflow-hidden">
            <div className="mx-auto flex min-h-[56px] w-full max-w-[1132px] shrink-0 items-center justify-between gap-2 px-3 py-2 sm:min-h-[65px] sm:px-6 sm:py-3">
                <Link
                    href={backHref}
                    aria-label="Back to Dashboard"
                    className="inline-flex h-11 min-w-11 items-center justify-center gap-1.5 whitespace-nowrap rounded-lg text-sm font-medium text-slate-700 no-underline transition-colors hover:text-teal-700 sm:min-w-0 sm:justify-start dark:text-slate-300 dark:hover:text-teal-400"
                >
                    <svg
                        width="14"
                        height="14"
                        viewBox="0 0 24 24"
                        fill="none"
                        stroke="currentColor"
                        strokeWidth="2.5"
                        className="shrink-0"
                    >
                        <path d="M15 18l-6-6 6-6" />
                    </svg>
                    <span className="hidden sm:inline">Back to Dashboard</span>
                </Link>

                {showNewButton ? (
                    <NewCategoryDropdown
                        onNewClick={onNewClick}
                        onImportClick={onImportClick}
                        onUseTemplateClick={onUseTemplateClick}
                    />
                ) : readOnlyLabel ? (
                    <span className="inline-flex items-center gap-1.5 rounded-full border border-slate-200 bg-white/80 px-3 py-1.5 text-xs font-medium text-slate-600 dark:border-slate-700 dark:bg-slate-800/80 dark:text-slate-300">
                        {readOnlyLabel}
                    </span>
                ) : null}
            </div>

            <div className="mx-auto flex min-h-0 w-full max-w-[1132px] flex-1 items-stretch gap-6 px-3 pb-3 sm:px-6 sm:pb-6">
                <div className="relative flex max-h-full min-w-0 flex-1 flex-col overflow-hidden rounded-2xl bg-[var(--color-app-card)] shadow-[0_4px_24px_rgba(0,0,0,0.08)]">
                    <div className="flex shrink-0 items-center gap-3 bg-[var(--color-app-header-teal)] px-5 py-4 text-base font-semibold text-white">
                        <svg
                            width="20"
                            height="20"
                            viewBox="0 0 24 24"
                            fill="none"
                            stroke="currentColor"
                            strokeWidth="2"
                        >
                            <path d="M22 19a2 2 0 01-2 2H4a2 2 0 01-2-2V5a2 2 0 012-2h5l2 3h9a2 2 0 012 2z" />
                        </svg>
                        <span>Category Manager</span>
                    </div>

                    <div className="flex shrink-0 flex-wrap items-center gap-1.5 border-b border-gray-200 bg-white px-4 py-3 dark:border-slate-700 dark:bg-slate-800">
                        <button
                            ref={filterBtnRef}
                            type="button"
                            onClick={() => setFilterOpen(!filterOpen)}
                            className={`flex h-11 w-11 shrink-0 cursor-pointer items-center justify-center rounded-md border-none transition-colors lg:h-auto lg:w-auto lg:p-1.5 ${
                                filterOpen
                                    ? 'bg-teal-50 text-teal-600 dark:bg-teal-950/40 dark:text-teal-400'
                                    : 'bg-transparent text-slate-500 hover:text-teal-600 dark:text-slate-400 dark:hover:text-teal-400'
                            }`}
                            title="Filters"
                            aria-label="Filters"
                            aria-expanded={filterOpen}
                        >
                            <svg
                                width="18"
                                height="18"
                                viewBox="0 0 24 24"
                                fill="none"
                                stroke="currentColor"
                                strokeWidth="2"
                            >
                                <polygon points="22 3 2 3 10 12.46 10 19 14 21 14 12.46 22 3" />
                            </svg>
                        </button>

                        <FilterChips filters={filters} onChange={onFiltersChange} />

                        <input
                            type="text"
                            className="h-11 min-w-[100px] flex-1 border-none bg-transparent text-base text-[var(--color-app-text-navy)] outline-none placeholder:text-[var(--color-app-text-light)] sm:text-sm"
                            placeholder="Lookup category..."
                            value={searchValue}
                            onChange={(e) => onSearchChange?.(e.target.value)}
                            aria-label="Lookup category"
                        />

                        {hasActiveFilters && (
                            <button
                                type="button"
                                data-clear-all-filters
                                onClick={clearAll}
                                className="h-11 shrink-0 cursor-pointer whitespace-nowrap border-none bg-transparent px-2 text-xs font-semibold text-teal-600 transition-colors hover:text-teal-700 dark:text-teal-400 dark:hover:text-teal-300"
                            >
                                Clear all
                            </button>
                        )}
                    </div>

                    <FilterDrawer
                        open={filterOpen}
                        onClose={() => setFilterOpen(false)}
                        filters={filters}
                        onChange={onFiltersChange}
                        availableSubtypes={availableSubtypes}
                        anchorRef={filterBtnRef}
                    />

                    <div className="flex-1 overflow-y-auto bg-white dark:bg-slate-900">{children}</div>
                </div>

                <div className="hidden w-[360px] shrink-0 overflow-y-auto lg:block">{sidePanel}</div>
            </div>

            {showMobilePanel && (
                <div className="fixed inset-0 z-50 lg:hidden">
                    <div
                        className="absolute inset-0 bg-black/30 transition-opacity"
                        onClick={onMobilePanelClose}
                        onKeyDown={(e) => e.key === 'Escape' && onMobilePanelClose?.()}
                        role="button"
                        tabIndex={-1}
                        aria-label="Close panel"
                    />
                    <div className="pt-safe absolute inset-y-0 right-0 flex w-full max-w-[400px] flex-col bg-[var(--color-app-page-bg,#e8f0f2)] shadow-2xl dark:bg-slate-900">
                        <div className="flex shrink-0 items-center px-2 py-1">
                            <button
                                type="button"
                                onClick={onMobilePanelClose}
                                className="inline-flex h-11 items-center gap-1.5 rounded-lg border-none bg-transparent px-2 text-sm font-medium text-slate-600 transition-colors hover:text-slate-800 dark:text-slate-400 dark:hover:text-slate-200"
                            >
                                <svg
                                    width="16"
                                    height="16"
                                    viewBox="0 0 24 24"
                                    fill="none"
                                    stroke="currentColor"
                                    strokeWidth="2.5"
                                >
                                    <path d="M15 18l-6-6 6-6" />
                                </svg>
                                Back
                            </button>
                        </div>
                        <div className="pb-safe-3 flex-1 overflow-y-auto px-3">{sidePanel}</div>
                    </div>
                </div>
            )}
        </div>
    );
};

export default CategoryManagerLayout;
