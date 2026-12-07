import { Check } from 'lucide-react';

export type ReconciliationStep = 1 | 2 | 3;

interface ReconciliationStepperBarProps {
    step: ReconciliationStep;
    onStepChange: (step: ReconciliationStep) => void;
    statementConfirmed: boolean;
    matchedCount: number;
    totalCount: number;
    isBalanced: boolean;
    isCompleted: boolean;
}

const STEPS: Array<{ id: ReconciliationStep; title: string; shortTitle: string; subtitle: string }> = [
    { id: 1, title: 'Statement', shortTitle: 'Statement', subtitle: 'Confirm account & balances' },
    { id: 2, title: 'Match entries', shortTitle: 'Match', subtitle: 'Link statement to journal' },
    { id: 3, title: 'Review & finalize', shortTitle: 'Review', subtitle: 'Check the result & finish' },
];

export default function ReconciliationStepperBar({
    step,
    onStepChange,
    statementConfirmed,
    matchedCount,
    totalCount,
    isBalanced,
    isCompleted,
}: ReconciliationStepperBarProps) {
    const progressPct = totalCount > 0 ? Math.min(100, Math.round((matchedCount / totalCount) * 100)) : 0;

    return (
        <div
            data-recon-stepper-bar
            className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-slate-200/90 bg-white px-4 py-3 shadow-2xs dark:border-slate-800 dark:bg-slate-900"
        >
            <ol className="flex min-w-0 flex-1 flex-wrap items-center gap-2 sm:flex-nowrap sm:gap-3">
                {STEPS.map((item, idx) => {
                    const isActive = step === item.id;
                    const isDone =
                        (item.id === 1 && statementConfirmed && step > 1) ||
                        (item.id === 2 &&
                            ((totalCount > 0 && matchedCount >= totalCount && isBalanced) || isCompleted) &&
                            step > 2) ||
                        (item.id === 3 && isCompleted);

                    return (
                        <li key={item.id} className="flex min-w-0 flex-1 items-center gap-2 sm:gap-3">
                            <button
                                type="button"
                                data-recon-step={item.id}
                                aria-current={isActive ? 'step' : undefined}
                                onClick={() => onStepChange(item.id)}
                                className="group flex min-w-0 cursor-pointer items-center gap-2.5 rounded-lg py-0.5 text-left transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-[#1E7E5F]"
                            >
                                <span
                                    className={`flex h-6 w-6 shrink-0 items-center justify-center rounded-full text-xs font-semibold transition-colors ${
                                        isActive
                                            ? 'bg-[#1E7E5F] text-white shadow-2xs'
                                            : isDone
                                              ? 'bg-emerald-50 text-[#1E7E5F] ring-1 ring-emerald-200 dark:bg-emerald-950/60 dark:text-emerald-300 dark:ring-emerald-800'
                                              : 'border border-slate-200 bg-white text-slate-400 group-hover:border-slate-300 group-hover:text-slate-600 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-500'
                                    }`}
                                >
                                    {isDone && !isActive ? <Check className="h-3.5 w-3.5" /> : item.id}
                                </span>
                                <span className="min-w-0">
                                    <span
                                        className={`block truncate text-xs font-semibold ${
                                            isActive
                                                ? 'text-slate-900 dark:text-white'
                                                : 'text-slate-500 group-hover:text-slate-700 dark:text-slate-400 dark:group-hover:text-slate-200'
                                        }`}
                                    >
                                        <span className="sm:hidden">{item.shortTitle}</span>
                                        <span className="hidden sm:inline">{item.title}</span>
                                    </span>
                                    <span className="hidden truncate text-[11px] text-slate-400 lg:block dark:text-slate-500">
                                        {item.subtitle}
                                    </span>
                                </span>
                            </button>
                            {idx < STEPS.length - 1 && (
                                <div
                                    aria-hidden="true"
                                    className="hidden h-px flex-1 bg-slate-200 sm:block dark:bg-slate-800"
                                />
                            )}
                        </li>
                    );
                })}
            </ol>

            {/* Right-side match count + progress bar only */}
            <div className="flex w-full shrink-0 items-center gap-3 border-t border-slate-200 pt-3 sm:w-auto sm:border-t-0 sm:border-l sm:pt-0 sm:pl-4 dark:border-slate-800">
                <div className="min-w-[96px] flex-1 sm:flex-none">
                    <div
                        data-recon-step-match-count
                        className="tabular-figures flex items-baseline justify-end gap-1 text-xs whitespace-nowrap"
                    >
                        <span className="font-bold text-slate-900 dark:text-white">{matchedCount}</span>
                        <span className="text-slate-400 dark:text-slate-500">/ {totalCount} matched</span>
                    </div>
                    <div className="mt-1 h-1.5 w-full overflow-hidden rounded-full bg-slate-100 dark:bg-slate-800">
                        <div
                            className="h-full rounded-full bg-[#1E7E5F] transition-all duration-300"
                            style={{ width: `${progressPct}%` }}
                        />
                    </div>
                </div>
            </div>
        </div>
    );
}
