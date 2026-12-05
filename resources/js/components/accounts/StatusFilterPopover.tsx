import React, { useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';

export type StatusFilterValue = 'active' | 'deactivated' | null;

const STATUS_OPTIONS: { value: 'active' | 'deactivated'; label: string; color: string }[] = [
    { value: 'active', label: 'Active', color: '#22c55e' },
    { value: 'deactivated', label: 'Inactive', color: '#94a3b8' },
];

export const StatusFilterChip: React.FC<{
    status: StatusFilterValue;
    onClear: () => void;
}> = ({ status, onClear }) => {
    if (!status) return null;
    const opt = STATUS_OPTIONS.find((o) => o.value === status);
    if (!opt) return null;

    return (
        <span className="inline-flex items-center gap-1 whitespace-nowrap rounded-[20px] border border-slate-300 bg-slate-50 px-2.5 py-0.5 text-xs font-semibold text-slate-700 dark:border-slate-600 dark:bg-slate-700 dark:text-slate-200">
            <span className="h-[7px] w-[7px] shrink-0 rounded-full" style={{ background: opt.color }} />
            {opt.label}
            <button
                type="button"
                aria-label={`Remove ${opt.label} filter`}
                className="flex cursor-pointer items-center border-none bg-transparent p-0 text-[0.9rem] leading-none text-slate-400 dark:text-slate-500"
                onClick={onClear}
            >
                ×
            </button>
        </span>
    );
};

const StatusIcon = () => (
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
        <circle cx="12" cy="12" r="10" />
        <path d="M8 14s1.5 2 4 2 4-2 4-2" />
        <line x1="9" y1="9" x2="9.01" y2="9" />
        <line x1="15" y1="9" x2="15.01" y2="9" />
    </svg>
);

export const StatusFilterPopover: React.FC<{
    open: boolean;
    onClose: () => void;
    status: StatusFilterValue;
    onChange: (status: StatusFilterValue) => void;
    anchorRef?: React.RefObject<HTMLButtonElement | null>;
}> = ({ open, onClose, status, onChange, anchorRef }) => {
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
        if (!open) return;

        const handleClickOutside = (e: MouseEvent) => {
            if (ref.current && !ref.current.contains(e.target as Node)) {
                if (anchorRef?.current?.contains(e.target as Node)) return;
                onClose();
            }
        };

        const rafId = requestAnimationFrame(() => {
            document.addEventListener('mousedown', handleClickOutside);
        });

        return () => {
            cancelAnimationFrame(rafId);
            document.removeEventListener('mousedown', handleClickOutside);
        };
    }, [open, onClose, anchorRef]);

    if (!open || typeof document === 'undefined') return null;

    const toggleStatus = (value: 'active' | 'deactivated') => {
        onChange(status === value ? null : value);
    };

    return createPortal(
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
                    aria-label="Close status filters"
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

            <div className="border-b border-gray-200 dark:border-slate-700">
                <div className="flex items-center gap-2 px-4 py-3 text-[0.85rem] font-semibold text-slate-800 dark:text-slate-200">
                    <svg
                        width="12"
                        height="12"
                        viewBox="0 0 24 24"
                        fill="none"
                        stroke="currentColor"
                        strokeWidth="2.5"
                        style={{ transform: 'rotate(90deg)' }}
                    >
                        <path d="M9 18l6-6-6-6" />
                    </svg>
                    <StatusIcon />
                    <span className="flex-1">Status</span>
                    {status && (
                        <span className="flex h-5 w-5 items-center justify-center rounded-full bg-[#2a9d8f] text-[0.7rem] font-bold text-white">
                            1
                        </span>
                    )}
                </div>
                <div className="px-4 pb-3 pl-9">
                    {STATUS_OPTIONS.map((opt) => (
                        <label
                            key={opt.value}
                            className="flex cursor-pointer items-center gap-2 py-1 text-[0.85rem] text-gray-700 dark:text-slate-300"
                        >
                            <span className="h-2 w-2 shrink-0 rounded-full" style={{ background: opt.color }} />
                            <span className="flex-1">{opt.label}</span>
                            <input
                                type="radio"
                                name="status-filter-popover"
                                checked={status === opt.value}
                                onChange={() => toggleStatus(opt.value)}
                                className="h-[18px] w-[18px] cursor-pointer accent-[#2a9d8f]"
                            />
                        </label>
                    ))}
                </div>
            </div>
        </div>,
        document.body,
    );
};
