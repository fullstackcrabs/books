import type { DatePreset, PresetOption } from '@/components/smart-date-filter/types';

function fmt(d: Date): string {
    const y = d.getFullYear();
    const m = String(d.getMonth() + 1).padStart(2, '0');
    const day = String(d.getDate()).padStart(2, '0');
    return `${y}-${m}-${day}`;
}

export function getPresetList(): PresetOption[] {
    return [
        { value: 'today', label: 'Today' },
        { value: 'yesterday', label: 'Yesterday' },
        { value: 'last_7_days', label: 'Last 7 Days' },
        { value: 'last_30_days', label: 'Last 30 Days' },
        { value: 'this_month', label: 'This Month' },
        { value: 'last_month', label: 'Last Month' },
        { value: 'this_quarter', label: 'This Quarter' },
        { value: 'last_quarter', label: 'Last Quarter' },
        { value: 'this_year', label: 'This Year' },
        { value: 'last_year', label: 'Last Year' },
        { value: 'year_to_date', label: 'Year to Date' },
    ];
}

export function computePreset(preset: DatePreset, referenceDate?: Date): { from: string; to: string; label: string } {
    const now = referenceDate ?? new Date();
    const y = now.getFullYear();
    const m = now.getMonth();
    const d = now.getDate();

    switch (preset) {
        case 'today': {
            const today = new Date(y, m, d);
            return { from: fmt(today), to: fmt(today), label: 'Today' };
        }
        case 'yesterday': {
            const yest = new Date(y, m, d - 1);
            return { from: fmt(yest), to: fmt(yest), label: 'Yesterday' };
        }
        case 'last_7_days':
            return { from: fmt(new Date(y, m, d - 6)), to: fmt(new Date(y, m, d)), label: 'Last 7 Days' };
        case 'last_30_days':
            return { from: fmt(new Date(y, m, d - 29)), to: fmt(new Date(y, m, d)), label: 'Last 30 Days' };
        case 'this_month':
            return { from: fmt(new Date(y, m, 1)), to: fmt(new Date(y, m + 1, 0)), label: 'This Month' };
        case 'last_month':
            return { from: fmt(new Date(y, m - 1, 1)), to: fmt(new Date(y, m, 0)), label: 'Last Month' };
        case 'this_quarter': {
            const q = Math.floor(m / 3);
            return { from: fmt(new Date(y, q * 3, 1)), to: fmt(new Date(y, q * 3 + 3, 0)), label: 'This Quarter' };
        }
        case 'last_quarter': {
            const q = Math.floor(m / 3);
            const prevQ = q === 0 ? 3 : q - 1;
            const prevY = q === 0 ? y - 1 : y;
            return {
                from: fmt(new Date(prevY, prevQ * 3, 1)),
                to: fmt(new Date(prevY, prevQ * 3 + 3, 0)),
                label: 'Last Quarter',
            };
        }
        case 'this_year':
            return { from: fmt(new Date(y, 0, 1)), to: fmt(new Date(y, 11, 31)), label: 'This Year' };
        case 'last_year':
            return { from: fmt(new Date(y - 1, 0, 1)), to: fmt(new Date(y - 1, 11, 31)), label: 'Last Year' };
        case 'year_to_date':
            return { from: fmt(new Date(y, 0, 1)), to: fmt(new Date(y, m + 1, 0)), label: 'Year to Date' };
        case 'custom':
            return { from: fmt(now), to: fmt(now), label: 'Custom' };
    }
}

export function stepRange(from: string, to: string, direction: -1 | 1): { from: string; to: string } {
    const start = new Date(`${from}T00:00:00`);
    const end = new Date(`${to}T00:00:00`);
    if (Number.isNaN(start.getTime()) || Number.isNaN(end.getTime())) {
        return { from, to };
    }

    const isMonthBoundary =
        start.getDate() === 1 && end.getDate() === new Date(end.getFullYear(), end.getMonth() + 1, 0).getDate();

    if (isMonthBoundary) {
        const months = (end.getFullYear() - start.getFullYear()) * 12 + (end.getMonth() - start.getMonth()) + 1;
        const nextStart = new Date(start.getFullYear(), start.getMonth() + direction * months, 1);
        const nextEnd = new Date(nextStart.getFullYear(), nextStart.getMonth() + months, 0);
        return { from: fmt(nextStart), to: fmt(nextEnd) };
    }

    const diffDays = Math.round((end.getTime() - start.getTime()) / 86_400_000) + 1;
    const nextStart = new Date(start.getFullYear(), start.getMonth(), start.getDate() + direction * diffDays);
    const nextEnd = new Date(end.getFullYear(), end.getMonth(), end.getDate() + direction * diffDays);
    return { from: fmt(nextStart), to: fmt(nextEnd) };
}

export function formatRangeLabel(from: string, to: string): string {
    if (!from || !to) return 'Select date range';
    const dFrom = new Date(`${from}T00:00:00`);
    const dTo = new Date(`${to}T00:00:00`);
    if (Number.isNaN(dFrom.getTime()) || Number.isNaN(dTo.getTime())) return `${from} – ${to}`;

    const monthShort = (d: Date) => d.toLocaleDateString('en-US', { month: 'short' });
    const monthLong = (d: Date) => d.toLocaleDateString('en-US', { month: 'long' });

    if (from === to) {
        return `${monthShort(dFrom)} ${dFrom.getDate()}, ${dFrom.getFullYear()}`;
    }

    const fromDay = dFrom.getDate();
    const toLastDay = new Date(dTo.getFullYear(), dTo.getMonth() + 1, 0).getDate();
    const isFullMonths = fromDay === 1 && dTo.getDate() === toLastDay;

    if (isFullMonths) {
        if (dFrom.getFullYear() === dTo.getFullYear()) {
            if (dFrom.getMonth() === dTo.getMonth()) {
                return `${monthLong(dFrom)} ${dFrom.getFullYear()}`;
            }
            if (dFrom.getMonth() === 0 && dTo.getMonth() === 11) {
                return String(dFrom.getFullYear());
            }
            return `${monthShort(dFrom)} – ${monthShort(dTo)} ${dFrom.getFullYear()}`;
        }
        return `${monthShort(dFrom)} ${dFrom.getFullYear()} – ${monthShort(dTo)} ${dTo.getFullYear()}`;
    }

    if (dFrom.getFullYear() === dTo.getFullYear()) {
        if (dFrom.getMonth() === dTo.getMonth()) {
            return `${monthShort(dFrom)} ${dFrom.getDate()} – ${dTo.getDate()}, ${dFrom.getFullYear()}`;
        }
        return `${monthShort(dFrom)} ${dFrom.getDate()} – ${monthShort(dTo)} ${dTo.getDate()}, ${dFrom.getFullYear()}`;
    }

    return `${monthShort(dFrom)} ${dFrom.getDate()}, ${dFrom.getFullYear()} – ${monthShort(dTo)} ${dTo.getDate()}, ${dTo.getFullYear()}`;
}

function isYearToDate(from: string, to: string, preset?: DatePreset): boolean {
    if (preset === 'year_to_date') return true;
    if (preset && preset !== 'custom') return false;

    const f = new Date(`${from}T00:00:00`);
    const t = new Date(`${to}T00:00:00`);
    if (Number.isNaN(f.getTime()) || Number.isNaN(t.getTime())) return false;
    const now = new Date();
    const today = new Date(now.getFullYear(), now.getMonth(), now.getDate());
    const currentMonthEnd = new Date(now.getFullYear(), now.getMonth() + 1, 0);

    const startsJan1ThisYear = f.getFullYear() === now.getFullYear() && f.getMonth() === 0 && f.getDate() === 1;
    if (!startsJan1ThisYear) return false;

    // Exclude unambiguous full calendar month (Jan), Q1 (Jan-Mar), and full year (Jan-Dec)
    const endsAtMonthEnd = t.getDate() === new Date(t.getFullYear(), t.getMonth() + 1, 0).getDate();
    if (endsAtMonthEnd && (t.getMonth() === 0 || t.getMonth() === 2 || t.getMonth() === 11)) {
        return false;
    }

    const endsNearToday = Math.abs(t.getTime() - today.getTime()) <= 86_400_000;
    const endsAtCurrentMonthEnd = t.getTime() === currentMonthEnd.getTime();
    return endsNearToday || endsAtCurrentMonthEnd;
}

export function computePrevRange(from: string, to: string, preset?: DatePreset): { from: string; to: string } {
    if (isYearToDate(from, to, preset)) return { from, to };
    return stepRange(from, to, -1);
}

export function computeNextRange(from: string, to: string, preset?: DatePreset): { from: string; to: string } {
    if (isYearToDate(from, to, preset)) return { from, to };
    return stepRange(from, to, 1);
}

export function isPrevDisabled(from: string, to: string, preset?: DatePreset): boolean {
    if (!from || !to) return true;
    if (isYearToDate(from, to, preset)) return true;
    const dFrom = new Date(`${from}T00:00:00`);
    return Number.isNaN(dFrom.getTime()) || dFrom.getFullYear() <= 1990;
}

export function isNextDisabled(from: string, to: string, preset?: DatePreset): boolean {
    if (!from || !to) return true;
    if (isYearToDate(from, to, preset)) return true;
    const next = computeNextRange(from, to, preset);
    const nextStart = new Date(`${next.from}T00:00:00`);
    if (Number.isNaN(nextStart.getTime())) return true;
    const now = new Date();
    const todayStart = new Date(now.getFullYear(), now.getMonth(), now.getDate());
    return nextStart > todayStart;
}
