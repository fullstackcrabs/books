import { Check, Loader2, Pencil } from 'lucide-react';

interface InlineEditBarProps {
    editCount: number;
    isApplying?: boolean;
    onCancel: () => void;
    onApply: () => void;
}

export default function InlineEditBar({ editCount, isApplying = false, onCancel, onApply }: InlineEditBarProps) {
    return (
        <div
            data-testid="inline-edit-bar"
            className="absolute inset-x-0 top-0 z-30 flex items-center justify-between gap-3 border-b border-slate-200 bg-white px-5 py-2.5 shadow-sm dark:border-slate-700 dark:bg-slate-800"
        >
            <div className="flex items-center gap-2">
                <Pencil className="h-4 w-4 shrink-0 text-[var(--color-app-header-teal)]" />
                <span className="text-[13px] font-semibold whitespace-nowrap text-slate-900 dark:text-white">
                    Editing {editCount} transaction{editCount !== 1 ? 's' : ''}…
                </span>
            </div>

            <div className="flex shrink-0 items-center gap-2.5">
                <button
                    type="button"
                    onClick={onCancel}
                    disabled={isApplying}
                    data-testid="inline-cancel"
                    className="cursor-pointer rounded-full px-4 py-1.5 text-[13px] font-medium text-slate-600 transition-colors hover:bg-slate-100 hover:text-slate-900 disabled:opacity-50 dark:text-slate-300 dark:hover:bg-slate-700 dark:hover:text-white"
                >
                    Cancel
                </button>
                <button
                    type="button"
                    onClick={onApply}
                    disabled={isApplying}
                    data-testid="inline-apply"
                    className="flex cursor-pointer items-center gap-1.5 rounded-full bg-[var(--color-app-header-teal)] px-4 py-1.5 text-[13px] font-semibold whitespace-nowrap text-white shadow-xs transition-colors hover:opacity-95 disabled:cursor-wait disabled:opacity-60"
                >
                    {isApplying ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Check className="h-3.5 w-3.5" />}
                    Apply {editCount}
                </button>
            </div>
        </div>
    );
}
