import { Calendar, ChevronDown } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { computePreset, type DatePreset, formatRangeLabel, getPresetList } from './dateRangePresets';

interface SmartDateFilterProps {
    dateFrom: string;
    dateTo: string;
    onChange: (from: string, to: string) => void;
    label?: string;
    hideChevron?: boolean;
    className?: string;
}

export default function SmartDateFilter({
    dateFrom,
    dateTo,
    onChange,
    label,
    hideChevron,
    className = '',
}: SmartDateFilterProps) {
    const [isOpen, setIsOpen] = useState(false);
    const [tab, setTab] = useState<'presets' | 'custom'>('presets');
    const [query, setQuery] = useState('');
    const [customFrom, setCustomFrom] = useState(dateFrom);
    const [customTo, setCustomTo] = useState(dateTo);
    const [popoverPos, setPopoverPos] = useState<{ top: number; left: number } | null>(null);

    const triggerRef = useRef<HTMLButtonElement>(null);
    const popoverRef = useRef<HTMLDivElement>(null);
    const inputRef = useRef<HTMLInputElement>(null);

    useEffect(() => {
        setCustomFrom(dateFrom);
        setCustomTo(dateTo);
    }, [dateFrom, dateTo]);

    useEffect(() => {
        if (!isOpen || !triggerRef.current) return;
        const rect = triggerRef.current.getBoundingClientRect();
        const popoverWidth = 300;
        const popoverHeight = 360;
        const vw = window.innerWidth;
        const vh = window.innerHeight;
        const gap = 6;
        let left = rect.left;
        if (left + popoverWidth > vw - 12) {
            left = Math.max(12, rect.right - popoverWidth);
        }
        const spaceBelow = vh - rect.bottom - gap;
        const top =
            spaceBelow >= popoverHeight || spaceBelow >= rect.top - gap
                ? rect.bottom + gap
                : Math.max(12, rect.top - gap - popoverHeight);
        setPopoverPos({ top, left });
        const timer = window.setTimeout(() => inputRef.current?.focus(), 40);
        return () => window.clearTimeout(timer);
    }, [isOpen]);

    useEffect(() => {
        if (!isOpen) return;
        const handleOutside = (e: MouseEvent) => {
            if (popoverRef.current?.contains(e.target as Node) || triggerRef.current?.contains(e.target as Node)) {
                return;
            }
            setIsOpen(false);
            setQuery('');
        };
        const handleKey = (e: KeyboardEvent) => {
            if (e.key === 'Escape') {
                setIsOpen(false);
                setQuery('');
            }
        };
        const handleResize = () => setIsOpen(false);
        document.addEventListener('mousedown', handleOutside);
        document.addEventListener('keydown', handleKey);
        window.addEventListener('resize', handleResize);
        return () => {
            document.removeEventListener('mousedown', handleOutside);
            document.removeEventListener('keydown', handleKey);
            window.removeEventListener('resize', handleResize);
        };
    }, [isOpen]);

    const presets = useMemo(() => {
        const list = getPresetList();
        const q = query.trim().toLowerCase();
        if (!q) return list;
        return list.filter((p) => p.label.toLowerCase().includes(q));
    }, [query]);

    const handleSelectPreset = (preset: DatePreset) => {
        const range = computePreset(preset);
        onChange(range.from, range.to);
        setIsOpen(false);
        setQuery('');
    };

    const handleApplyCustom = () => {
        if (!customFrom || !customTo || customFrom > customTo) return;
        onChange(customFrom, customTo);
        setIsOpen(false);
        setQuery('');
    };

    const displayLabel = label ?? formatRangeLabel(dateFrom, dateTo);

    return (
        <>
            <button
                ref={triggerRef}
                type="button"
                data-smart-date-trigger
                onClick={() => setIsOpen((v) => !v)}
                className={`inline-flex cursor-pointer items-center gap-1.5 transition-colors ${className}`}
            >
                <Calendar className="h-3.5 w-3.5 shrink-0 opacity-80" />
                <span className="truncate">{displayLabel}</span>
                {!hideChevron && <ChevronDown className="h-3.5 w-3.5 shrink-0 opacity-70" />}
            </button>

            {isOpen &&
                popoverPos &&
                typeof document !== 'undefined' &&
                createPortal(
                    <div
                        ref={popoverRef}
                        style={{ top: popoverPos.top, left: popoverPos.left, width: 300 }}
                        className="fixed z-50 overflow-hidden rounded-xl border border-slate-200 bg-white shadow-xl dark:border-slate-700 dark:bg-slate-900"
                    >
                        <div className="flex border-b border-slate-100 px-2 pt-2 dark:border-slate-800">
                            <button
                                type="button"
                                onClick={() => setTab('presets')}
                                className={`flex-1 cursor-pointer border-b-2 pb-2 text-xs font-semibold transition-colors ${
                                    tab === 'presets'
                                        ? 'border-indigo-600 text-indigo-600 dark:border-indigo-400 dark:text-indigo-400'
                                        : 'border-transparent text-slate-500 hover:text-slate-700 dark:text-slate-400'
                                }`}
                            >
                                Presets
                            </button>
                            <button
                                type="button"
                                onClick={() => setTab('custom')}
                                className={`flex-1 cursor-pointer border-b-2 pb-2 text-xs font-semibold transition-colors ${
                                    tab === 'custom'
                                        ? 'border-indigo-600 text-indigo-600 dark:border-indigo-400 dark:text-indigo-400'
                                        : 'border-transparent text-slate-500 hover:text-slate-700 dark:text-slate-400'
                                }`}
                            >
                                Custom range
                            </button>
                        </div>

                        {tab === 'presets' ? (
                            <div className="p-2">
                                <input
                                    ref={inputRef}
                                    type="text"
                                    value={query}
                                    onChange={(e) => setQuery(e.target.value)}
                                    placeholder="Filter presets…"
                                    className="mb-2 w-full rounded-lg border border-slate-200 bg-slate-50 px-2.5 py-1.5 text-xs text-slate-800 focus:border-indigo-500 focus:bg-white focus:outline-none dark:border-slate-700 dark:bg-slate-800 dark:text-slate-100"
                                />
                                <div className="max-h-60 space-y-0.5 overflow-y-auto">
                                    {presets.map((p) => {
                                        const r = computePreset(p.value);
                                        const isActive = r.from === dateFrom && r.to === dateTo;
                                        return (
                                            <button
                                                key={p.value}
                                                type="button"
                                                onClick={() => handleSelectPreset(p.value)}
                                                className={`flex w-full cursor-pointer items-center justify-between rounded-lg px-2.5 py-1.5 text-left text-xs transition-colors ${
                                                    isActive
                                                        ? 'bg-indigo-50 font-semibold text-indigo-700 dark:bg-indigo-950/60 dark:text-indigo-300'
                                                        : 'text-slate-700 hover:bg-slate-100 dark:text-slate-200 dark:hover:bg-slate-800'
                                                }`}
                                            >
                                                <span>{p.label}</span>
                                                <span className="text-[10px] text-slate-400">{r.from}</span>
                                            </button>
                                        );
                                    })}
                                    {presets.length === 0 && (
                                        <p className="py-3 text-center text-xs text-slate-400">No matching presets</p>
                                    )}
                                </div>
                            </div>
                        ) : (
                            <div className="space-y-3 p-3">
                                <div>
                                    <label className="mb-1 block text-[11px] font-semibold text-slate-600 dark:text-slate-300">
                                        From
                                    </label>
                                    <input
                                        type="date"
                                        value={customFrom}
                                        onChange={(e) => setCustomFrom(e.target.value)}
                                        className="w-full rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-xs text-slate-800 focus:border-indigo-500 focus:outline-none dark:border-slate-700 dark:bg-slate-800 dark:text-slate-100"
                                    />
                                </div>
                                <div>
                                    <label className="mb-1 block text-[11px] font-semibold text-slate-600 dark:text-slate-300">
                                        To
                                    </label>
                                    <input
                                        type="date"
                                        value={customTo}
                                        onChange={(e) => setCustomTo(e.target.value)}
                                        className="w-full rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-xs text-slate-800 focus:border-indigo-500 focus:outline-none dark:border-slate-700 dark:bg-slate-800 dark:text-slate-100"
                                    />
                                </div>
                                {customFrom && customTo && customFrom > customTo && (
                                    <p className="text-[11px] text-rose-600 dark:text-rose-400">
                                        Start date must be on or before end date.
                                    </p>
                                )}
                                <div className="flex justify-end gap-2 pt-1">
                                    <button
                                        type="button"
                                        onClick={() => setIsOpen(false)}
                                        className="cursor-pointer rounded-lg px-3 py-1.5 text-xs font-medium text-slate-600 hover:bg-slate-100 dark:text-slate-300 dark:hover:bg-slate-800"
                                    >
                                        Cancel
                                    </button>
                                    <button
                                        type="button"
                                        disabled={!customFrom || !customTo || customFrom > customTo}
                                        onClick={handleApplyCustom}
                                        className="cursor-pointer rounded-lg bg-indigo-600 px-3 py-1.5 text-xs font-semibold text-white hover:bg-indigo-700 disabled:cursor-not-allowed disabled:opacity-50"
                                    >
                                        Apply
                                    </button>
                                </div>
                            </div>
                        )}
                    </div>,
                    document.body,
                )}
        </>
    );
}
