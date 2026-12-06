import { useId, useState } from 'react';
import { formatMoney, getCurrencyMeta } from '@/lib/money';
import type { CategorySummaryBucket } from '@/types/books';

interface CategoryAreaChartProps {
    buckets: CategorySummaryBucket[];
    currency: string;
}

function formatCompactTick(val: number, symbol: string): string {
    if (val === 0) return `${symbol}0`;
    const sign = val < 0 ? '-' : '';
    const abs = Math.abs(val);
    if (abs >= 1_000_000) {
        return `${sign}${symbol}${(abs / 1_000_000).toFixed(1).replace(/\.0$/, '')}M`;
    }
    if (abs >= 1_000) {
        return `${sign}${symbol}${(abs / 1_000).toFixed(1).replace(/\.0$/, '')}k`;
    }
    return `${sign}${symbol}${abs.toFixed(0)}`;
}

export function CategoryAreaChart({ buckets, currency }: CategoryAreaChartProps) {
    const gradId = useId();
    const [hoveredPoint, setHoveredPoint] = useState<{
        x: number;
        y: number;
        rawValue: string;
        label: string;
    } | null>(null);

    if (!buckets || buckets.length === 0) return null;

    const symbol = getCurrencyMeta(currency).symbol;
    const numericData = buckets.map((b, index) => ({
        index,
        label: b.label,
        rawValue: b.value,
        value: Number(b.value) || 0,
    }));

    const chartW = 800;
    const chartH = 180;
    const padL = 52;
    const padR = 12;
    const padT = 26;
    const padB = 28;
    const plotW = chartW - padL - padR;
    const plotH = chartH - padT - padB;

    const actualMax = Math.max(...numericData.map((d) => d.value));
    const actualMin = Math.min(...numericData.map((d) => d.value));
    const range = actualMax - actualMin || 1;

    const rawStep = range > 0 ? Math.pow(10, Math.floor(Math.log10(range))) : 1000;
    const niceStep = range / rawStep > 5 ? rawStep * 2 : Math.max(rawStep, 100);

    const yTicks = Array.from(new Set([actualMin, 0, actualMax, actualMax + niceStep])).sort((a, b) => a - b);

    const renderMax = yTicks[yTicks.length - 1];
    const renderMin = yTicks[0];
    const renderRange = renderMax - renderMin || 1;
    const renderPadding = renderRange * 0.1;

    const yMax = renderMax + renderPadding;
    const yMin = renderMin < 0 ? renderMin - renderPadding : 0;
    const yRange = yMax - yMin || 1;

    const toX = (i: number) => padL + (numericData.length > 1 ? (i / (numericData.length - 1)) * plotW : plotW / 2);
    const toY = (val: number) => padT + plotH - ((val - yMin) / yRange) * plotH;

    const labelStep = numericData.length > 14 ? 3 : numericData.length > 8 ? 2 : 1;
    const xLabels = numericData.filter((_, i) => i === 0 || i === numericData.length - 1 || i % labelStep === 0);

    // Skip flat 0 buckets lacking activity (matches buwiz-books)
    const activePoints = numericData
        .filter((d) => d.value !== 0)
        .map((d) => ({
            x: toX(d.index),
            y: toY(d.value),
            rawValue: d.rawValue,
            label: d.label,
        }));

    const linePath = activePoints.map((p, i) => `${i === 0 ? 'M' : 'L'}${p.x},${p.y}`).join(' ');
    const chartBottom = padT + plotH;
    const areaPath =
        activePoints.length > 0
            ? `${linePath} L${activePoints[activePoints.length - 1].x},${chartBottom} L${activePoints[0].x},${chartBottom} Z`
            : '';

    return (
        <svg
            data-category-area-chart
            viewBox={`0 0 ${chartW} ${chartH}`}
            className="block h-[180px] w-full overflow-visible"
            preserveAspectRatio="none"
        >
            {yTicks.map((v) => (
                <g key={v}>
                    <line
                        x1={padL}
                        y1={toY(v)}
                        x2={chartW - padR}
                        y2={toY(v)}
                        stroke="currentColor"
                        className="text-slate-200 dark:text-slate-700"
                        strokeWidth="0.75"
                        strokeDasharray={v === 0 ? '0' : '3,3'}
                    />
                    <text x={padL - 6} y={toY(v) + 3} textAnchor="end" fontSize="9" fill="#94a3b8" fontWeight="500">
                        {formatCompactTick(v, symbol)}
                    </text>
                </g>
            ))}

            {xLabels.map((d) => (
                <text
                    key={d.index}
                    x={toX(d.index)}
                    y={chartH - 4}
                    textAnchor="middle"
                    fontSize="9"
                    fill="#94a3b8"
                    fontWeight="500"
                >
                    {d.label}
                </text>
            ))}

            <defs>
                <linearGradient id={gradId} x1="0" y1="0" x2="0" y2="1">
                    <stop offset="0%" stopColor="rgba(99, 102, 241, 0.25)" />
                    <stop offset="100%" stopColor="rgba(99, 102, 241, 0.02)" />
                </linearGradient>
            </defs>

            {areaPath && <path d={areaPath} fill={`url(#${gradId})`} />}
            {linePath && <path d={linePath} fill="none" stroke="#6366f1" strokeWidth="2" strokeLinejoin="round" />}

            {activePoints.map((p, i) => (
                <circle
                    key={`${p.label}-${i}`}
                    cx={p.x}
                    cy={p.y}
                    r="4"
                    fill="#6366f1"
                    stroke="white"
                    strokeWidth="1.5"
                    className="cursor-pointer transition-all"
                    onMouseEnter={() => setHoveredPoint(p)}
                    onMouseLeave={() => setHoveredPoint(null)}
                />
            ))}

            {hoveredPoint && (
                <g pointerEvents="none">
                    <rect
                        x={Math.min(Math.max(hoveredPoint.x - 54, 4), chartW - 112)}
                        y={Math.max(hoveredPoint.y - 32, 2)}
                        width="108"
                        height="24"
                        fill="#1e293b"
                        rx="5"
                    />
                    <text
                        x={Math.min(Math.max(hoveredPoint.x, 58), chartW - 58)}
                        y={Math.max(hoveredPoint.y - 16, 17)}
                        textAnchor="middle"
                        fill="white"
                        fontSize="10"
                        fontWeight="600"
                    >
                        {formatMoney(hoveredPoint.rawValue, currency)}
                    </text>
                </g>
            )}
        </svg>
    );
}
