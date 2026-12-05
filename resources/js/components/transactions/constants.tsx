import React from 'react';
import { ICON_PATHS } from '@/components/accounts/icons';
import type { JournalStatus, TransactionType } from '@/types/books';

export const inputClass =
    'w-full rounded-md border border-[#e2e8f0] bg-white px-3 py-2 text-sm text-[#1e293b] placeholder-[#94a3b8] transition-colors focus:border-[var(--color-app-header-teal)] focus:ring-1 focus:ring-[var(--color-app-header-teal)] focus:outline-none dark:border-slate-600 dark:bg-slate-800 dark:text-slate-200 dark:placeholder-slate-500';

export const labelClass = 'mb-1.5 flex items-center gap-1.5 text-xs font-semibold text-[#475569] dark:text-slate-400';

export const TRANSACTION_TABS: ReadonlyArray<{
    id: TransactionType;
    label: string;
    shortDesc: string;
    icon: React.ReactNode;
}> = [
    {
        id: 'journal',
        label: 'Journal',
        shortDesc: 'Multi-line double entry',
        icon: (
            <svg
                width="18"
                height="18"
                viewBox="0 0 24 24"
                fill="none"
                dangerouslySetInnerHTML={{ __html: ICON_PATHS.Journal ?? '' }}
            />
        ),
    },
    {
        id: 'pay_in',
        label: 'Pay In',
        shortDesc: 'Money received',
        icon: (
            <svg
                width="18"
                height="18"
                viewBox="0 0 24 24"
                fill="none"
                dangerouslySetInnerHTML={{ __html: ICON_PATHS.CoinsHand ?? '' }}
            />
        ),
    },
    {
        id: 'pay_out',
        label: 'Pay Out',
        shortDesc: 'Money spent',
        icon: (
            <svg
                width="18"
                height="18"
                viewBox="0 0 24 24"
                fill="none"
                dangerouslySetInnerHTML={{ __html: ICON_PATHS.CoinsHand02 ?? '' }}
            />
        ),
    },
    {
        id: 'transfer',
        label: 'Transfer',
        shortDesc: 'Between accounts',
        icon: (
            <svg
                width="18"
                height="18"
                viewBox="0 0 24 24"
                fill="none"
                dangerouslySetInnerHTML={{ __html: ICON_PATHS.ArrowSwitch ?? '' }}
            />
        ),
    },
];

export const TYPE_LABELS: Record<TransactionType, string> = {
    journal: 'Journal Entry',
    pay_in: 'Pay In',
    pay_out: 'Pay Out',
    transfer: 'Transfer',
};

export const TYPE_BADGE_STYLES: Record<TransactionType, string> = {
    journal: 'bg-indigo-50 text-indigo-700 dark:bg-indigo-950/50 dark:text-indigo-300',
    pay_in: 'bg-emerald-50 text-emerald-700 dark:bg-emerald-950/50 dark:text-emerald-300',
    pay_out: 'bg-rose-50 text-rose-700 dark:bg-rose-950/50 dark:text-rose-300',
    transfer: 'bg-sky-50 text-sky-700 dark:bg-sky-950/50 dark:text-sky-300',
};

export const STATUS_LABELS: Record<JournalStatus, string> = {
    draft: 'Draft',
    posted: 'Posted',
    void: 'Void',
};

export const STATUS_BADGE_STYLES: Record<JournalStatus, string> = {
    draft: 'bg-amber-100 text-amber-800 dark:bg-amber-900/35 dark:text-amber-300',
    posted: 'bg-emerald-100 text-emerald-800 dark:bg-emerald-900/35 dark:text-emerald-300',
    void: 'bg-red-100 text-red-700 dark:bg-red-900/35 dark:text-red-300',
};
