import { CURRENCY_MAP } from './money';
import type { WorkspaceRole } from '@/types/books';

export const SUPPORTED_CURRENCIES = Object.values(CURRENCY_MAP);

export interface TimezoneOption {
    value: string;
    label: string;
}

export const COMMON_TIMEZONES: TimezoneOption[] = [
    { value: 'Asia/Manila', label: 'Asia/Manila (PHT, UTC+08:00)' },
    { value: 'Asia/Singapore', label: 'Asia/Singapore (SGT, UTC+08:00)' },
    { value: 'Asia/Tokyo', label: 'Asia/Tokyo (JST, UTC+09:00)' },
    { value: 'Asia/Hong_Kong', label: 'Asia/Hong_Kong (HKT, UTC+08:00)' },
    { value: 'Australia/Sydney', label: 'Australia/Sydney (AEST/AEDT)' },
    { value: 'Europe/London', label: 'Europe/London (GMT/BST)' },
    { value: 'Europe/Berlin', label: 'Europe/Berlin (CET/CEST)' },
    { value: 'America/New_York', label: 'America/New_York (ET)' },
    { value: 'America/Chicago', label: 'America/Chicago (CT)' },
    { value: 'America/Los_Angeles', label: 'America/Los_Angeles (PT)' },
    { value: 'UTC', label: 'UTC (Coordinated Universal Time)' },
];

export const WORKSPACE_ROLE_META: Record<WorkspaceRole, { label: string; description: string; badgeClass: string }> = {
    owner: {
        label: 'Owner',
        description: 'Full control over workspace, billing, roles, and accounting periods.',
        badgeClass:
            'bg-amber-50 text-amber-700 border-amber-200 dark:bg-amber-500/15 dark:text-amber-300 dark:border-amber-500/30',
    },
    admin: {
        label: 'Admin',
        description: 'Manage workspace settings, team members, webhooks, and all accounting data.',
        badgeClass:
            'bg-indigo-50 text-indigo-700 border-indigo-200 dark:bg-indigo-500/15 dark:text-indigo-300 dark:border-indigo-500/30',
    },
    accountant: {
        label: 'Accountant',
        description: 'Post, amend, void journals, close accounting periods, reconcile, and run reports.',
        badgeClass:
            'bg-emerald-50 text-emerald-700 border-emerald-200 dark:bg-emerald-500/15 dark:text-emerald-300 dark:border-emerald-500/30',
    },
    bookkeeper: {
        label: 'Bookkeeper',
        description: 'Record and categorize transactions, draft journals, and match bank statements.',
        badgeClass:
            'bg-teal-50 text-teal-700 border-teal-200 dark:bg-teal-500/15 dark:text-teal-300 dark:border-teal-500/30',
    },
    viewer: {
        label: 'Viewer',
        description: 'Read-only access to the ledger, chart of accounts, reconciliations, and reports.',
        badgeClass:
            'bg-slate-100 text-slate-600 border-slate-200 dark:bg-white/10 dark:text-slate-300 dark:border-white/15',
    },
};

export const WEBHOOK_EVENT_OPTIONS = [
    { value: 'journal.posted', label: 'journal.posted' },
    { value: 'journal.voided', label: 'journal.voided' },
    { value: 'journal.amended', label: 'journal.amended' },
    { value: 'reconciliation.finalized', label: 'reconciliation.finalized' },
    { value: 'period.closed', label: 'period.closed' },
    { value: 'period.reopened', label: 'period.reopened' },
    { value: 'account.updated', label: 'account.updated' },
    { value: 'category_mapping.updated', label: 'category_mapping.updated' },
] as const;
