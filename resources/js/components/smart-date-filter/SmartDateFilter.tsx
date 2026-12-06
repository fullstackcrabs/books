import { useEffect, useRef, useState } from 'react';
import { Calendar, ChevronDown, ChevronLeft, ChevronRight } from 'lucide-react';
import { DayPicker } from '@/components/ui/DayPicker';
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
    const containerRef = useRef<HTMLDivElement>(null);

    useEffect(() => {
        if (!open) return;
        const onPointerDown = (e: MouseEvent) => {
            if (!containerRef.current?.contains(e.target as Node)) {
                setOpen(false);
            }
        };
        const onKeyDown = (e: KeyboardEvent) => {
            if (e.key === 'Escape') setOpen(false);
        };
        document.addEventListener('mousedown', onPointerDown);
        document.addEventListener('keydown', onKeyDown);
        return () => {
            document.removeEventListener('mousedown', onPointerDown);
            document.removeEventListener('keydown', onKeyDown);
        };
    }, [open]);

    const presets = getPresetList();

    const applyPreset = (preset: DatePreset) => {
        const computed = computePreset(preset);
        onChange({ from: computed.from, to: computed.to, label: computed.label, preset });
        setOpen(false);
    };

    const prevDisabled = variant === 'header' && isPrevDisabled(value.from, value.to);
    const nextDisabled = variant === 'header' && isNextDisabled(value.from, value.to);

    const handleStep = (direction: -1 | 1) => {
        const stepped =
            direction === -1 ? computePrevRange(value.from, value.to) : computeNextRange(value.from, value.to);
        onChange({
            from: stepped.from,
            to: stepped.to,
            label: formatRangeLabel(stepped.from, stepped.to),
            preset: 'custom',
        });
    };

    const handleDaySelect = (date: string) => {
        if (activeField === 'from') {
            const nextTo = date > value.to ? date : value.to;
            onChange({ from: date, to: nextTo, label: formatRangeLabel(date, nextTo), preset: 'custom' });
            setActiveField('to');
        } else {
            const nextFrom = date < value.from ? date : value.from;
            onChange({ from: nextFrom, to: date, label: formatRangeLabel(nextFrom, date), preset: 'custom' });
            setActiveField('from');
            setOpen(false);
        }
    };

    const displayLabel = value.label ?? formatRangeLabel(value.from, value.to);
    const isHeader = variant === 'header';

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
                onClick={() => setOpen((prev) => !prev)}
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

            {open && (
                <div
                    className={`absolute top-full z-50 mt-2 flex w-[min(92vw,520px)] flex-col overflow-hidden rounded-xl border border-slate-200 bg-white shadow-2xl sm:flex-row dark:border-slate-700 dark:bg-slate-900 ${
                        isHeader ? 'left-0' : 'right-0'
                    }`}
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
                                    className={`rounded-lg px-2.5 py-1.5 text-left text-xs font-medium transition-colors ${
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
                                className={`rounded-lg border px-2.5 py-1.5 text-left text-xs ${
                                    activeField === 'from'
                                        ? 'border-[#2a9d8f] bg-emerald-50/50 dark:bg-emerald-950/30'
                                        : 'border-slate-200 dark:border-slate-700'
                                }`}
                            >
                                <span className="block text-[10px] font-semibold text-slate-400 uppercase">From</span>
                                <span className="font-mono text-slate-800 dark:text-slate-100">{value.from}</span>
                            </button>
                            <button
                                type="button"
                                onClick={() => setActiveField('to')}
                                className={`rounded-lg border px-2.5 py-1.5 text-left text-xs ${
                                    activeField === 'to'
                                        ? 'border-[#2a9d8f] bg-emerald-50/50 dark:bg-emerald-950/30'
                                        : 'border-slate-200 dark:border-slate-700'
                                }`}
                            >
                                <span className="block text-[10px] font-semibold text-slate-400 uppercase">To</span>
                                <span className="font-mono text-slate-800 dark:text-slate-100">{value.to}</span>
                            </button>
                        </div>

                        <DayPicker
                            rangeStart={value.from}
                            rangeEnd={value.to}
                            selected={activeField === 'from' ? value.from : value.to}
                            onSelect={handleDaySelect}
                        />
                    </div>
                </div>
            )}
        </div>
    );
}
