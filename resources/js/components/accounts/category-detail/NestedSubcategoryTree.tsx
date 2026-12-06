import { Link } from '@inertiajs/react';
import { ChevronRight } from 'lucide-react';
import { useState } from 'react';
import { renderIconSvg } from '@/components/accounts/CategoryForm';
import { formatMoney } from '@/lib/money';
import {
    type AccountTreeNode,
    type ChildCategoryMonthPoint,
    type ChildCategoryStat,
    workspacePath,
} from '@/types/books';

function Sparkline({ data }: { data: ChildCategoryMonthPoint[] }) {
    if (!data || data.length === 0) {
        return (
            <div className="flex h-8 w-24 shrink-0 items-center justify-center">
                <div className="h-0.5 w-full rounded-full bg-slate-200 dark:bg-slate-700" />
            </div>
        );
    }

    const values = data.map((d) => Number(d.value) || 0);
    const max = Math.max(...values);
    const min = Math.min(...values);
    const range = max - min;

    if (range === 0) {
        return (
            <div className="flex h-8 w-24 shrink-0 items-center justify-center">
                <div className="h-0.5 w-full rounded-full bg-slate-300 dark:bg-slate-600" />
            </div>
        );
    }

    const width = 96;
    const height = 32;
    const padding = 4;

    const points = values
        .map((v, i) => {
            const x = padding + (i / Math.max(values.length - 1, 1)) * (width - padding * 2);
            const normalizedY = (v - min) / range;
            const y = height - padding - normalizedY * (height - padding * 2);
            return `${x},${y}`;
        })
        .join(' ');

    const isPositiveTrend = values[values.length - 1] >= values[0];
    const color = isPositiveTrend ? '#14b8a6' : '#ef4444';

    return (
        <svg viewBox={`0 0 ${width} ${height}`} className="h-8 w-24 shrink-0">
            <polyline
                points={points}
                fill="none"
                stroke={color}
                strokeWidth="1.5"
                strokeLinecap="round"
                strokeLinejoin="round"
            />
        </svg>
    );
}

interface NestedSubcategoryTreeProps {
    slug: string;
    nodes: AccountTreeNode[];
    childStats: Record<string, ChildCategoryStat>;
    timeSeriesData: Record<string, ChildCategoryMonthPoint[]>;
    currency: string;
    depth?: number;
}

export function NestedSubcategoryTree({
    slug,
    nodes,
    childStats,
    timeSeriesData,
    currency,
    depth = 0,
}: NestedSubcategoryTreeProps) {
    const [expandedIds, setExpandedIds] = useState<Set<string>>(() => new Set(nodes.map((n) => n.id)));

    const toggle = (id: string) => {
        setExpandedIds((prev) => {
            const next = new Set(prev);
            if (next.has(id)) next.delete(id);
            else next.add(id);
            return next;
        });
    };

    return (
        <div className="space-y-0.5">
            {nodes.map((node) => {
                const stats = childStats[node.id] ?? { count: 0, balance: '0' };
                const isExpanded = expandedIds.has(node.id);
                const hasChildren = (node.children?.length ?? 0) > 0;
                const sparklineData = timeSeriesData[node.id] ?? [];
                const absBalance = stats.balance.startsWith('-') ? stats.balance.slice(1) : stats.balance;

                return (
                    <div key={node.id}>
                        <div className="group flex w-full items-center" style={{ paddingLeft: depth * 20 }}>
                            <button
                                type="button"
                                onClick={() => hasChildren && toggle(node.id)}
                                className="flex min-w-0 flex-1 cursor-pointer items-center gap-2 rounded-lg px-3 py-2 transition-colors hover:bg-[#f1f5f9] dark:hover:bg-slate-800"
                            >
                                <span className="w-4 shrink-0 text-[#94a3b8]">
                                    {hasChildren ? (
                                        <ChevronRight
                                            className={`h-3 w-3 transition-transform ${isExpanded ? 'rotate-90' : ''}`}
                                        />
                                    ) : (
                                        <span className="inline-block h-1.5 w-1.5 rounded-full bg-[#cbd5e1] dark:bg-slate-600" />
                                    )}
                                </span>

                                {node.icon ? (
                                    <span className="flex h-4 w-4 shrink-0 items-center justify-center text-slate-400">
                                        {renderIconSvg(node.icon)}
                                    </span>
                                ) : (
                                    <div className="flex h-4 w-4 shrink-0 items-center justify-center rounded bg-indigo-100 text-[8px] font-bold text-indigo-600 dark:bg-indigo-950/60 dark:text-indigo-300">
                                        {node.name.substring(0, 1).toUpperCase()}
                                    </div>
                                )}

                                <div className="min-w-0 flex-1 text-left">
                                    <div className="truncate text-sm font-medium text-[#1e293b] dark:text-white">
                                        {node.name}
                                    </div>
                                    {node.account_number && (
                                        <div className="font-mono text-[10px] text-[#94a3b8]">
                                            {node.account_number}
                                        </div>
                                    )}
                                </div>

                                <Sparkline data={sparklineData} />

                                <span className="tabular-figures w-28 shrink-0 text-right text-sm font-semibold text-[#1e293b] dark:text-white">
                                    {formatMoney(absBalance, currency)}
                                </span>

                                <span className="shrink-0 rounded-full bg-[#f1f5f9] px-1.5 py-0.5 text-[10px] font-medium text-[#94a3b8] dark:bg-slate-700">
                                    {stats.count}
                                </span>
                            </button>

                            <Link
                                href={workspacePath(slug, `/accounts/category/${node.id}`)}
                                aria-label={`View ${node.name} details`}
                                className="shrink-0 p-2 text-[#cbd5e1] transition-colors hover:text-indigo-500"
                            >
                                <ChevronRight className="h-4 w-4" />
                            </Link>
                        </div>

                        {hasChildren && isExpanded && (
                            <NestedSubcategoryTree
                                slug={slug}
                                nodes={node.children}
                                childStats={childStats}
                                timeSeriesData={timeSeriesData}
                                currency={currency}
                                depth={depth + 1}
                            />
                        )}
                    </div>
                );
            })}
        </div>
    );
}
