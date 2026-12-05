import React, { useMemo } from 'react';
import { useTheme } from '@/components/ThemeContext';
import type { AccountConnection, AccountType } from '@/types/books';
import { iconLibrary, renderIconSvg } from './CategoryForm';

export interface CategoryRowProps {
    id: string;
    name: string;
    accountNumber?: string | null;
    description?: string | null;
    accountType: AccountType;
    icon?: string | null;
    level: number;
    isSelected?: boolean;
    isExpanded?: boolean;
    hasChildren?: boolean;
    isDeactivated?: boolean;
    connections?: AccountConnection[];
    onClick?: (id: string) => void;
    onToggle?: (id: string) => void;
    onEdit?: (id: string) => void;
    onAddChild?: (id: string) => void;
    onNavigate?: (id: string) => void;
}

const typeColors: Record<AccountType, { bg: string; darkBg: string; icon: string; darkIcon: string }> = {
    asset: { bg: '#e8f5e9', darkBg: '#1b3a2a', icon: '#2e7d32', darkIcon: '#66bb6a' },
    liability: { bg: '#fce4ec', darkBg: '#3a1a24', icon: '#c62828', darkIcon: '#ef5350' },
    equity: { bg: '#e3f2fd', darkBg: '#1a2a3d', icon: '#1565c0', darkIcon: '#42a5f5' },
    revenue: { bg: '#e8f5e9', darkBg: '#1b3a2a', icon: '#2e7d32', darkIcon: '#66bb6a' },
    expense: { bg: '#fff3e0', darkBg: '#3a2a1a', icon: '#e65100', darkIcon: '#ff9800' },
    cost_of_revenue: { bg: '#fff3e0', darkBg: '#3a2a1a', icon: '#e65100', darkIcon: '#ff9800' },
    other_income: { bg: '#e0f2f1', darkBg: '#1a332f', icon: '#00695c', darkIcon: '#4db6ac' },
    other_expense: { bg: '#fce4ec', darkBg: '#3a1a24', icon: '#c62828', darkIcon: '#ef5350' },
};

const typeIcons: Record<AccountType, React.ReactNode> = {
    asset: (
        <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
            <rect x="3" y="3" width="18" height="18" rx="2" />
            <path d="M3 9h18" />
            <path d="M9 21V9" />
        </svg>
    ),
    liability: (
        <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
            <path d="M9 5H7a2 2 0 00-2 2v12a2 2 0 002 2h10a2 2 0 002-2V7a2 2 0 00-2-2h-2" />
            <rect x="9" y="3" width="6" height="4" rx="1" />
        </svg>
    ),
    equity: (
        <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
            <path d="M3 3v18h18" />
            <path d="M7 16l4-8 4 5 5-6" />
        </svg>
    ),
    revenue: (
        <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
            <line x1="12" y1="1" x2="12" y2="23" />
            <path d="M17 5H9.5a3.5 3.5 0 000 7h5a3.5 3.5 0 010 7H6" />
        </svg>
    ),
    expense: (
        <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
            <rect x="2" y="5" width="20" height="14" rx="2" />
            <path d="M2 10h20" />
        </svg>
    ),
    cost_of_revenue: (
        <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
            <path d="M21 16V8a2 2 0 00-1-1.73l-7-4a2 2 0 00-2 0l-7 4A2 2 0 003 8v8a2 2 0 001 1.73l7 4a2 2 0 002 0l7-4A2 2 0 0021 16z" />
        </svg>
    ),
    other_income: (
        <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
            <circle cx="12" cy="12" r="10" />
            <path d="M8 14s1.5 2 4 2 4-2 4-2" />
            <line x1="9" y1="9" x2="9.01" y2="9" />
            <line x1="15" y1="9" x2="15.01" y2="9" />
        </svg>
    ),
    other_expense: (
        <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
            <circle cx="12" cy="12" r="10" />
            <path d="M16 8l-8 8" />
            <path d="M8 8l8 8" />
        </svg>
    ),
};

const ConnectionBadges: React.FC<{ connections: AccountConnection[] }> = ({ connections }) => {
    if (!connections.length) return null;
    return (
        <div className="flex shrink-0 items-center">
            {connections.slice(0, 3).map((conn, idx) => (
                <div
                    key={`${conn.name}-${idx}`}
                    className={`flex h-7 w-7 items-center justify-center rounded-full border-2 border-white bg-gray-200 text-[0.625rem] font-semibold text-[#6b7c93] dark:border-slate-900 dark:bg-slate-700 dark:text-slate-300 ${idx === 0 ? '' : '-ml-1.5'}`}
                    title={conn.name}
                >
                    {conn.logo_url ? (
                        <img src={conn.logo_url} alt={conn.name} className="h-full w-full rounded-full object-cover" />
                    ) : (
                        conn.name.charAt(0).toUpperCase()
                    )}
                </div>
            ))}
            {connections.length > 3 && (
                <div className="-ml-1.5 flex h-7 w-7 items-center justify-center rounded-full border-2 border-white bg-gray-200 text-[0.625rem] font-semibold text-[#6b7c93] dark:border-slate-900 dark:bg-slate-700 dark:text-slate-300">
                    +{connections.length - 3}
                </div>
            )}
        </div>
    );
};

const ActionButtons: React.FC<{
    id: string;
    isSelected?: boolean;
    onEdit?: (id: string) => void;
    onAddChild?: (id: string) => void;
    onNavigate?: (id: string) => void;
}> = ({ id, onEdit, onAddChild, onNavigate, isSelected }) => (
    <div className="flex items-center gap-1 opacity-0 transition-opacity group-hover:opacity-100">
        {onAddChild && (
            <button
                className="flex h-9 min-h-11 w-9 min-w-11 cursor-pointer items-center justify-center rounded-full border-none bg-transparent text-slate-500 transition-all hover:bg-slate-200/60 hover:text-slate-700 lg:min-h-0 lg:min-w-0 dark:text-slate-300 dark:hover:bg-slate-600 dark:hover:text-white"
                onClick={(e) => {
                    e.stopPropagation();
                    onAddChild(id);
                }}
                type="button"
                title="Add child category"
                aria-label="Add child category"
            >
                <svg
                    width="18"
                    height="18"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="1.5"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                >
                    <path d="M3 3v10.2c0 1.68 0 2.52.327 3.162a3 3 0 001.311 1.311C5.28 18 6.12 18 7.8 18H15m0 0a3 3 0 106 0 3 3 0 00-6 0M3 8h12m0 0a3 3 0 106 0 3 3 0 00-6 0" />
                </svg>
            </button>
        )}
        {onEdit && (
            <button
                className="flex h-9 min-h-11 w-9 min-w-11 cursor-pointer items-center justify-center rounded-full border-none bg-transparent text-slate-500 transition-all hover:bg-slate-200/60 hover:text-slate-700 lg:min-h-0 lg:min-w-0 dark:text-slate-300 dark:hover:bg-slate-600 dark:hover:text-white"
                onClick={(e) => {
                    e.stopPropagation();
                    onEdit(id);
                }}
                type="button"
                title="Edit category"
                aria-label="Edit category"
            >
                <svg
                    width="18"
                    height="18"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="1.5"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                >
                    <path d="M18.5 2.5a2.121 2.121 0 013 3L12 15l-4 1 1-4 9.5-9.5z" />
                </svg>
            </button>
        )}
        <button
            className="flex h-9 min-h-11 w-9 min-w-11 cursor-pointer items-center justify-center rounded-full border-none bg-transparent text-slate-500 opacity-0 transition-all group-hover:opacity-70 hover:bg-slate-200/60 hover:text-slate-700 lg:min-h-0 lg:min-w-0 dark:text-slate-300 dark:hover:bg-slate-600 dark:hover:text-white"
            onClick={(e) => {
                e.stopPropagation();
                onNavigate?.(id);
            }}
            type="button"
            title={isSelected ? 'View details' : 'View category'}
            aria-label={isSelected ? 'View details' : 'View category'}
        >
            {isSelected ? (
                <svg
                    width="18"
                    height="18"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="1.5"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                >
                    <path d="M7 17L17 7" />
                    <path d="M7 7h10v10" />
                </svg>
            ) : (
                <svg
                    width="18"
                    height="18"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="1.5"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                >
                    <path d="M9 18l6-6-6-6" />
                </svg>
            )}
        </button>
    </div>
);

const EMPTY_CONNECTIONS: AccountConnection[] = [];

export const CategoryRow: React.FC<CategoryRowProps> = ({
    id,
    name,
    accountNumber,
    description,
    accountType,
    icon,
    level,
    isSelected = false,
    isExpanded = false,
    hasChildren = false,
    isDeactivated = false,
    connections = EMPTY_CONNECTIONS,
    onClick,
    onToggle,
    onEdit,
    onAddChild,
    onNavigate,
}) => {
    const handleRowClick = () => onClick?.(id);

    const handleToggleClick = (e: React.MouseEvent) => {
        e.stopPropagation();
        onToggle?.(id);
    };

    const { resolved } = useTheme();
    const isDark = resolved === 'dark';
    const colors = typeColors[accountType] || typeColors.asset;
    const iconBg = isDark ? colors.darkBg : colors.bg;
    const iconColor = isDark ? colors.darkIcon : colors.icon;

    const renderedIcon = useMemo(() => {
        if (icon) {
            const match = iconLibrary.find((i) => i.id === icon);
            if (match) {
                return <span className="inline-flex h-[18px] w-[18px] scale-90">{renderIconSvg(match.id, 18)}</span>;
            }
        }
        return typeIcons[accountType] || typeIcons.asset;
    }, [icon, accountType]);

    return (
        <div
            className={`group grid cursor-pointer grid-cols-12 items-center border-b border-[#f0f1f3] px-4 py-3 transition-colors hover:bg-[#f8f9fb] dark:border-slate-700 dark:hover:bg-slate-800 ${
                isSelected ? 'bg-[#e8f4fe] dark:bg-slate-700' : ''
            } ${isDeactivated ? 'opacity-60' : ''}`}
            style={{ paddingLeft: `${16 + level * 24}px` }}
            onClick={handleRowClick}
        >
            <div className="col-span-9 flex min-w-0 items-center gap-3 sm:col-span-6">
                {hasChildren ? (
                    <button
                        type="button"
                        className="flex h-9 min-h-11 w-9 min-w-11 shrink-0 cursor-pointer items-center justify-center rounded-lg border-none text-base lg:min-h-0 lg:min-w-0"
                        style={{ backgroundColor: iconBg, color: iconColor }}
                        onClick={handleToggleClick}
                        aria-label={isExpanded ? 'Collapse' : 'Expand'}
                    >
                        {isExpanded ? (
                            <>
                                <span className="group-hover:hidden">{renderedIcon}</span>
                                <span className="hidden items-center justify-center group-hover:flex">
                                    <svg
                                        width="16"
                                        height="16"
                                        viewBox="0 0 24 24"
                                        fill="none"
                                        stroke="currentColor"
                                        strokeWidth="2.5"
                                    >
                                        <path d="M6 9l6 6 6-6" />
                                    </svg>
                                </span>
                            </>
                        ) : (
                            <svg
                                width="16"
                                height="16"
                                viewBox="0 0 24 24"
                                fill="none"
                                stroke="currentColor"
                                strokeWidth="2.5"
                            >
                                <path d="M9 18l6-6-6-6" />
                            </svg>
                        )}
                    </button>
                ) : (
                    <div
                        className="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg text-base"
                        style={{ backgroundColor: iconBg, color: iconColor }}
                    >
                        {renderedIcon}
                    </div>
                )}

                <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-2">
                        <span className="truncate text-[0.9375rem] font-semibold text-[var(--color-app-text-navy)]">
                            {name}
                        </span>
                        {accountNumber && (
                            <span className="tabular-figures shrink-0 font-mono text-[0.8125rem] font-normal text-[var(--color-app-text-light)]">
                                {accountNumber}
                            </span>
                        )}
                        {isDeactivated && (
                            <span className="shrink-0 rounded bg-slate-200 px-1.5 py-0.5 text-[10px] font-semibold uppercase text-slate-600 dark:bg-slate-700 dark:text-slate-300">
                                Inactive
                            </span>
                        )}
                    </div>
                    {description && (
                        <div className="mt-0.5 truncate text-[0.8125rem] text-[var(--color-app-text-light)]">
                            {description}
                        </div>
                    )}
                </div>
            </div>

            <div className="hidden justify-center sm:col-span-3 sm:flex">
                <ConnectionBadges connections={connections} />
            </div>

            <div className="col-span-3 flex justify-end">
                <ActionButtons
                    id={id}
                    isSelected={isSelected}
                    onEdit={onEdit}
                    onAddChild={onAddChild}
                    onNavigate={onNavigate}
                />
            </div>
        </div>
    );
};

export default CategoryRow;
