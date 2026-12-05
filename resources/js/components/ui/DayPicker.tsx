import { useMemo, useState } from 'react';
import { ChevronLeft, ChevronRight } from 'lucide-react';

export interface DayPickerProps {
    selected?: string;
    rangeStart?: string;
    rangeEnd?: string;
    onSelect: (date: string) => void;
    initialMonth?: Date;
}

const WEEKDAYS = ['Su', 'Mo', 'Tu', 'We', 'Th', 'Fr', 'Sa'] as const;
const MONTH_NAMES = [
    'January',
    'February',
    'March',
    'April',
    'May',
    'June',
    'July',
    'August',
    'September',
    'October',
    'November',
    'December',
] as const;

function toYmd(year: number, month: number, day: number): string {
    return `${year}-${String(month + 1).padStart(2, '0')}-${String(day).padStart(2, '0')}`;
}

function parseYmd(value?: string): Date | null {
    if (!value) return null;
    const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(value);
    if (!match) return null;
    return new Date(Number(match[1]), Number(match[2]) - 1, Number(match[3]));
}

export function DayPicker({ selected, rangeStart, rangeEnd, onSelect, initialMonth }: DayPickerProps) {
    const seed = parseYmd(selected ?? rangeStart) ?? initialMonth ?? new Date();
    const [viewYear, setViewYear] = useState(seed.getFullYear());
    const [viewMonth, setViewMonth] = useState(seed.getMonth());

    const today = useMemo(() => {
        const now = new Date();
        return toYmd(now.getFullYear(), now.getMonth(), now.getDate());
    }, []);

    const days = useMemo(() => {
        const firstDayOfWeek = new Date(viewYear, viewMonth, 1).getDay();
        const daysInMonth = new Date(viewYear, viewMonth + 1, 0).getDate();
        const cells: Array<{ date: string; day: number } | null> = [];
        for (let i = 0; i < firstDayOfWeek; i += 1) cells.push(null);
        for (let day = 1; day <= daysInMonth; day += 1) {
            cells.push({ date: toYmd(viewYear, viewMonth, day), day });
        }
        return cells;
    }, [viewYear, viewMonth]);

    const goPrevMonth = () => {
        if (viewMonth === 0) {
            setViewMonth(11);
            setViewYear((y) => y - 1);
        } else {
            setViewMonth((m) => m - 1);
        }
    };

    const goNextMonth = () => {
        if (viewMonth === 11) {
            setViewMonth(0);
            setViewYear((y) => y + 1);
        } else {
            setViewMonth((m) => m + 1);
        }
    };

    return (
        <div className="w-full select-none">
            <div className="mb-2 flex items-center justify-between">
                <button
                    type="button"
                    onClick={goPrevMonth}
                    aria-label="Previous month"
                    className="flex h-7 w-7 items-center justify-center rounded-lg text-slate-500 transition-colors hover:bg-slate-100 hover:text-slate-900 dark:text-slate-400 dark:hover:bg-slate-800 dark:hover:text-slate-100"
                >
                    <ChevronLeft className="h-4 w-4" />
                </button>
                <span className="text-xs font-semibold text-slate-800 dark:text-slate-200">
                    {MONTH_NAMES[viewMonth]} {viewYear}
                </span>
                <button
                    type="button"
                    onClick={goNextMonth}
                    aria-label="Next month"
                    className="flex h-7 w-7 items-center justify-center rounded-lg text-slate-500 transition-colors hover:bg-slate-100 hover:text-slate-900 dark:text-slate-400 dark:hover:bg-slate-800 dark:hover:text-slate-100"
                >
                    <ChevronRight className="h-4 w-4" />
                </button>
            </div>

            <div className="mb-1 grid grid-cols-7 gap-0.5 text-center">
                {WEEKDAYS.map((wd) => (
                    <div key={wd} className="py-1 text-[10px] font-semibold text-slate-400 dark:text-slate-500">
                        {wd}
                    </div>
                ))}
            </div>

            <div className="grid grid-cols-7 gap-0.5">
                {days.map((cell, idx) => {
                    if (!cell) return <div key={`blank-${idx}`} className="h-8" />;
                    const isSelected = cell.date === selected || cell.date === rangeStart || cell.date === rangeEnd;
                    const inRange =
                        Boolean(rangeStart && rangeEnd) &&
                        cell.date > (rangeStart ?? '') &&
                        cell.date < (rangeEnd ?? '');
                    const isToday = cell.date === today;

                    return (
                        <button
                            key={cell.date}
                            type="button"
                            onClick={() => onSelect(cell.date)}
                            className={`flex h-8 w-full items-center justify-center rounded-lg text-xs font-medium transition-colors tabular-figures ${
                                isSelected
                                    ? 'bg-[#2a9d8f] font-semibold text-white'
                                    : inRange
                                      ? 'bg-emerald-50 text-emerald-800 dark:bg-emerald-950/50 dark:text-emerald-200'
                                      : isToday
                                        ? 'border border-[#2a9d8f]/50 text-[#2a9d8f] hover:bg-emerald-50 dark:hover:bg-emerald-950/40'
                                        : 'text-slate-700 hover:bg-slate-100 dark:text-slate-300 dark:hover:bg-slate-800'
                            }`}
                        >
                            {cell.day}
                        </button>
                    );
                })}
            </div>
        </div>
    );
}
