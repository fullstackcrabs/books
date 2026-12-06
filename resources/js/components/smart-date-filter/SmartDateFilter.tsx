import { Calendar, ChevronDown, ChevronLeft, ChevronRight } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import {
    computeNextRange,
    computePreset,
    computePrevRange,
    formatRangeLabel,
    getPresetList,
    isNextDisabled,
    isPrevDisabled,
} from '@/components/smart-date-filter/presets';
import type { DatePreset, DateRangeValue } from '@/components/smart-date-filter/types';
import { DayPicker } from '@/components/ui/DayPicker';

export interface SmartDateFilterProps {
    value: DateRangeValue;
    onChange: (next: DateRangeValue) => void;
    showSteppers?: boolean;
    variant?: 'default' | 'header';
    className?: string;
}

export function SmartDateFilter({
    value,
    onChange,
    showSteppers = true,
    variant = 'default',
    className = '',
}: SmartDateFilterProps) {
    const [open, setOpen] = useState(false);
    const [activeField, setActiveField] = useState<'from' | 'to'>('from');
    const [draftFrom, setDraftFrom] = useState(value.from);
    const [draftTo, setDraftTo] = useState(value.to);
    const [popoverPos, setPopoverPos] = useState<{ top: number; left: number; maxHeight: number } | null>(null);
    const containerRef = useRef<HTMLDivElement>(null);
    const popoverRef = useRef<HTMLDivElement>(null);

    const isHeader = variant === 'header';

    const updatePosition = () => {
        const el = containerRef.current;
        if (!el) return;
        const rect = el.getBoundingClientRect();
        const width = Math.min(window.innerWidth * 0.92, 520);
        const pad = 12;
        const preferredLeft = isHeader ? rect.left : rect.right - width;
        const left = Math.max(pad, Math.min(preferredLeft, window.innerWidth - width - pad));
        const belowTop = rect.bottom + 8;
        const availableBelow = window.innerHeight - belowTop - pad;
        const top =
            availableBelow >= 280
                ? belowTop
                : Math.max(pad, window.innerHeight - Math.min(window.innerHeight - pad * 2, 520) - pad);
        const maxHeight = Math.max(180, window.innerHeight - top - pad);
        setPopoverPos({ top, left, maxHeight });
    };

    const toggleOpen = () => {
        setOpen((prev) => {
            const next = !prev;
            if (next) {
                setDraftFrom(value.from);
                setDraftTo(value.to);
                setActiveField('from');
                updatePosition();
            }
            return next;
        });
    };

    useEffect(() => {
        if (!open) return;
        updatePosition();
        const onPointerDown = (e: MouseEvent) => {
            const target = e.target as Node;
            if (!containerRef.current?.contains(target) && !popoverRef.current?.contains(target)) {
                setOpen(false);
            }
        };
        const onKeyDown = (e: KeyboardEvent) => {
            if (e.key === 'Escape') setOpen(false);
        };
        const onResize = () => updatePosition();
        document.addEventListener('mousedown', onPointerDown);
        document.addEventListener('keydown', onKeyDown);
        window.addEventListener('resize', onResize);
        return () => {
            document.removeEventListener('mousedown', onPointerDown);
            document.removeEventListener('keydown', onKeyDown);
            window.removeEventListener('resize', onResize);
        };
    }, [open, isHeader]);

    const presets = getPresetList();

    const applyPreset = (preset: DatePreset) => {
        const computed = computePreset(preset);
        onChange({ from: computed.from, to: computed.to, label: computed.label, preset });
        setOpen(false);
    };

    const prevDisabled = isHeader && isPrevDisabled(value.from, value.to, value.preset);
    const nextDisabled = isHeader && isNextDisabled(value.from, value.to, value.preset);

    const handleStep = (direction: -1 | 1) => {
        const stepped =
            direction === -1
                ? computePrevRange(value.from, value.to, value.preset)
                : computeNextRange(value.from, value.to, value.preset);
        onChange({
            from: stepped.from,
            to: stepped.to,
            label: formatRangeLabel(stepped.from, stepped.to),
            preset: 'custom',
        });
    };

    const handleDaySelect = (date: string) => {
        if (activeField === 'from') {
            const nextTo = date > draftTo ? date : draftTo;
            setDraftFrom(date);
            setDraftTo(nextTo);
            setActiveField('to');
        } else {
            const nextFrom = date < draftFrom ? date : draftFrom;
            setDraftFrom(nextFrom);
            setDraftTo(date);
            setActiveField('from');
            setOpen(false);
            onChange({ from: nextFrom, to: date, label: formatRangeLabel(nextFrom, date), preset: 'custom' });
        }
    };

    const displayLabel = value.label ?? formatRangeLabel(value.from, value.to);

    const popover =
        open && popoverPos ? (
            <div
                ref={popoverRef}
                style={{
                    position: 'fixed',
                    top: popoverPos.top,
                    left: popoverPos.left,
                    maxHeight: popoverPos.maxHeight,
                }}
                className="z-[9999] flex w-[min(92vw,520px)] flex-col overflow-y-auto rounded-xl border border-slate-200 bg-white shadow-2xl sm:flex-row dark:border-slate-700 dark:bg-slate-900"
            >
                <div className="w-full border-b border-slate-100 p-2 sm:w-44 sm:border-r sm:border-b-0 dark:border-slate-800">
                    <div className="px-2 py-1 text-[10px] font-semibold tracking-wider text-slate-400 uppercase">
                        Presets
                    </div>
                    <div className="mt-1 grid grid-cols-2 gap-1 sm:grid-cols-1">
                        {presets.map((preset) => (
                            <button
                                key={preset.value}
                                type="button"
                                onClick={() => applyPreset(preset.value)}
                                className={`cursor-pointer rounded-lg px-2.5 py-1.5 text-left text-xs font-medium transition-colors ${
                                    value.preset === preset.value
                                        ? 'bg-emerald-50 text-emerald-700 dark:bg-emerald-950/50 dark:text-emerald-300'
                                        : 'text-slate-700 hover:bg-slate-100 dark:text-slate-300 dark:hover:bg-slate-800'
                                }`}
                            >
                                {preset.label}
                            </button>
                        ))}
                    </div>
                </div>

                <div className="flex-1 p-3">
                    <div className="mb-3 grid grid-cols-2 gap-2">
                        <button
                            type="button"
                            onClick={() => setActiveField('from')}
                            className={`cursor-pointer rounded-lg border px-2.5 py-1.5 text-left text-xs ${
                                activeField === 'from'
                                    ? 'border-[#2a9d8f] bg-emerald-50/50 dark:bg-emerald-950/30'
                                    : 'border-slate-200 dark:border-slate-700'
                            }`}
                        >
                            <span className="block text-[10px] font-semibold text-slate-400 uppercase">From</span>
                            <span className="font-mono text-slate-800 dark:text-slate-100">{draftFrom}</span>
                        </button>
                        <button
                            type="button"
                            onClick={() => setActiveField('to')}
                            className={`cursor-pointer rounded-lg border px-2.5 py-1.5 text-left text-xs ${
                                activeField === 'to'
                                    ? 'border-[#2a9d8f] bg-emerald-50/50 dark:bg-emerald-950/30'
                                    : 'border-slate-200 dark:border-slate-700'
                            }`}
                        >
                            <span className="block text-[10px] font-semibold text-slate-400 uppercase">To</span>
                            <span className="font-mono text-slate-800 dark:text-slate-100">{draftTo}</span>
                        </button>
                    </div>

                    <DayPicker
                        rangeStart={draftFrom}
                        rangeEnd={draftTo}
                        selected={activeField === 'from' ? draftFrom : draftTo}
                        onSelect={handleDaySelect}
                    />
                </div>
            </div>
        ) : null;

    return (
        <div
            ref={containerRef}
            className={`relative inline-flex items-center ${isHeader ? 'gap-0 rounded-lg bg-white/10' : 'gap-1'} ${className}`}
        >
            {showSteppers && (
                <button
                    type="button"
                    disabled={prevDisabled}
                    onClick={() => handleStep(-1)}
                    aria-label="Previous period"
                    className={
                        isHeader
                            ? `flex h-8 w-8 shrink-0 items-center justify-center rounded-l-lg transition-colors ${
                                  prevDisabled
                                      ? 'cursor-not-allowed text-white/20'
                                      : 'cursor-pointer text-white/75 hover:bg-white/10 hover:text-white'
                              }`
                            : 'flex h-9 w-8 cursor-pointer items-center justify-center rounded-lg border border-slate-200 bg-white text-slate-600 transition-colors hover:bg-slate-50 hover:text-slate-900 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300 dark:hover:bg-slate-800'
                    }
                >
                    <ChevronLeft className={isHeader ? 'h-3.5 w-3.5' : 'h-4 w-4'} />
                </button>
            )}

            <button
                type="button"
                data-smart-date-trigger
                onClick={toggleOpen}
                className={
                    isHeader
                        ? 'flex h-8 cursor-pointer items-center gap-1.5 px-2 text-xs font-medium text-white/85 transition-colors hover:bg-white/10 hover:text-white'
                        : 'flex h-9 cursor-pointer items-center gap-2 rounded-lg border border-slate-200 bg-white px-3 text-sm font-medium text-slate-800 transition-colors hover:border-slate-300 hover:bg-slate-50 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-100 dark:hover:bg-slate-800'
                }
            >
                {!isHeader && <Calendar className="h-4 w-4 text-[#2a9d8f]" />}
                <span className="truncate tabular-figures">{displayLabel}</span>
                <ChevronDown
                    className={`h-3.5 w-3.5 transition-transform ${isHeader ? 'text-white/70' : 'text-slate-400'} ${open ? 'rotate-180' : ''}`}
                />
            </button>

            {showSteppers && (
                <button
                    type="button"
                    disabled={nextDisabled}
                    onClick={() => handleStep(1)}
                    aria-label="Next period"
                    className={
                        isHeader
                            ? `flex h-8 w-8 shrink-0 items-center justify-center rounded-r-lg transition-colors ${
                                  nextDisabled
                                      ? 'cursor-not-allowed text-white/20'
                                      : 'cursor-pointer text-white/75 hover:bg-white/10 hover:text-white'
                              }`
                            : 'flex h-9 w-8 cursor-pointer items-center justify-center rounded-lg border border-slate-200 bg-white text-slate-600 transition-colors hover:bg-slate-50 hover:text-slate-900 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300 dark:hover:bg-slate-800'
                    }
                >
                    <ChevronRight className={isHeader ? 'h-3.5 w-3.5' : 'h-4 w-4'} />
                </button>
            )}

            {popover && typeof document !== 'undefined' ? createPortal(popover, document.body) : null}
        </div>
    );
}
