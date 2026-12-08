import { useMemo, useState } from 'react';
import type { FormEvent } from 'react';
import { Head, Link, useForm, usePage } from '@inertiajs/react';
import { ArrowLeft, Building2, Globe, Sparkles } from 'lucide-react';
import { Combobox } from '@/components/ui/Combobox';
import { AppLayout } from '@/layouts/AppLayout';
import { COMMON_TIMEZONES, SUPPORTED_CURRENCIES } from '@/lib/constants';
import { formatMoney, getCurrencyMeta } from '@/lib/money';
import { workspacePath } from '@/types/books';
import type { SharedProps } from '@/types/books';

function slugifyWorkspace(input: string): string {
    return input
        .toLowerCase()
        .trim()
        .replace(/[^a-z0-9]+/g, '-')
        .replace(/^-+|-+$/g, '')
        .slice(0, 48);
}

function slugifyWorkspaceDraft(input: string): string {
    return input
        .toLowerCase()
        .replace(/[^a-z0-9]+/g, '-')
        .replace(/-{2,}/g, '-')
        .replace(/^-+/, '')
        .slice(0, 48);
}

export interface WorkspaceCreateProps {
    defaultCurrency?: string;
    defaultTimezone?: string;
}

export default function WorkspaceCreate({
    defaultCurrency = 'PHP',
    defaultTimezone = 'Asia/Manila',
}: WorkspaceCreateProps) {
    const { workspace } = usePage<SharedProps>().props;
    const [slugTouched, setSlugTouched] = useState(false);

    const form = useForm({
        name: '',
        slug: '',
        functional_currency: defaultCurrency,
        timezone: defaultTimezone,
    });

    const currencyOptions = useMemo(
        () =>
            SUPPORTED_CURRENCIES.map((c) => ({
                value: c.code,
                label: `${c.code} — ${c.name}`,
                sublabel: `Symbol: ${c.symbol} · ${c.minorUnits} decimals`,
            })),
        [],
    );

    const timezoneOptions = COMMON_TIMEZONES;

    const selectedCurrencyMeta = getCurrencyMeta(form.data.functional_currency);

    const handleNameChange = (value: string) => {
        form.setData('name', value);
        if (!slugTouched) {
            form.setData('slug', slugifyWorkspace(value));
        }
    };

    const handleSubmit = (e: FormEvent) => {
        e.preventDefault();
        form.transform((data) => ({
            ...data,
            name: data.name.trim(),
            slug: slugifyWorkspace(data.slug),
        }));
        form.post('/workspaces');
    };

    const content = (
        <div className="mx-auto max-w-2xl px-4 py-8 sm:px-6">
            <Head title="Create Workspace — Books" />

            {workspace && (
                <Link
                    href={workspacePath(workspace.slug, '/transactions')}
                    className="mb-4 inline-flex items-center gap-1.5 rounded-md text-xs font-medium text-slate-500 transition-colors hover:text-slate-800 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-app-action-primary)] dark:text-slate-400 dark:hover:text-slate-200"
                >
                    <ArrowLeft className="h-3.5 w-3.5" />
                    Back to {workspace.name}
                </Link>
            )}

            <div className="overflow-hidden rounded-2xl border border-slate-200 bg-white shadow-sm dark:border-slate-800 dark:bg-slate-900">
                <div className="books-header-gradient px-6 py-6 text-white">
                    <div className="flex items-center gap-3">
                        <div className="flex h-11 w-11 items-center justify-center rounded-xl bg-white/15 backdrop-blur-xs">
                            <Building2 className="h-6 w-6 text-white" />
                        </div>
                        <div>
                            <h1 className="text-xl font-bold tracking-tight">Create a Workspace</h1>
                            <p className="mt-0.5 text-xs text-white/85">
                                Each workspace has its own Chart of Accounts, ledger, reconciliations, and team roles.
                            </p>
                        </div>
                    </div>
                </div>

                <form onSubmit={handleSubmit} className="space-y-5 p-6">
                    <div>
                        <label
                            htmlFor="workspace-name"
                            className="mb-1.5 block text-xs font-semibold text-slate-700 dark:text-slate-300"
                        >
                            Workspace / Company Name
                        </label>
                        <input
                            id="workspace-name"
                            type="text"
                            required
                            value={form.data.name}
                            onChange={(e) => handleNameChange(e.target.value)}
                            placeholder="Acme Philippines Inc."
                            aria-invalid={Boolean(form.errors.name)}
                            aria-describedby={form.errors.name ? 'workspace-name-error' : undefined}
                            className="w-full rounded-xl border border-slate-200 bg-white px-3.5 py-2.5 text-sm text-slate-900 transition-colors focus:border-[#2a9d8f] focus:ring-2 focus:ring-[#2a9d8f]/15 focus:outline-none dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
                        />
                        {form.errors.name && (
                            <p
                                id="workspace-name-error"
                                role="alert"
                                className="mt-1 text-xs text-red-600 dark:text-red-400"
                            >
                                {form.errors.name}
                            </p>
                        )}
                    </div>

                    <div>
                        <label
                            htmlFor="workspace-slug"
                            className="mb-1.5 block text-xs font-semibold text-slate-700 dark:text-slate-300"
                        >
                            Workspace URL Slug
                        </label>
                        <div className="flex items-center overflow-hidden rounded-xl border border-slate-200 bg-slate-50 focus-within:border-[#2a9d8f] focus-within:ring-2 focus-within:ring-[#2a9d8f]/15 dark:border-slate-700 dark:bg-slate-800/60">
                            <span className="border-r border-slate-200 px-3 py-2.5 font-mono text-xs text-slate-500 dark:border-slate-700 dark:text-slate-400">
                                /w/
                            </span>
                            <input
                                id="workspace-slug"
                                type="text"
                                required
                                value={form.data.slug}
                                onChange={(e) => {
                                    setSlugTouched(true);
                                    form.setData('slug', slugifyWorkspaceDraft(e.target.value));
                                }}
                                placeholder="acme-ph"
                                onBlur={() => form.setData('slug', slugifyWorkspace(form.data.slug))}
                                aria-invalid={Boolean(form.errors.slug)}
                                aria-describedby={form.errors.slug ? 'workspace-slug-error' : 'workspace-slug-help'}
                                className="w-full bg-white px-3 py-2.5 font-mono text-sm text-slate-900 focus:outline-none dark:bg-slate-950 dark:text-slate-100"
                            />
                        </div>
                        <p id="workspace-slug-help" className="mt-1 text-[11px] text-slate-500 dark:text-slate-400">
                            URL-scoped tenancy lets you keep multiple workspaces open in separate browser tabs safely.
                        </p>
                        {form.errors.slug && (
                            <p
                                id="workspace-slug-error"
                                role="alert"
                                className="mt-1 text-xs text-red-600 dark:text-red-400"
                            >
                                {form.errors.slug}
                            </p>
                        )}
                    </div>

                    <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                        <div>
                            <label
                                htmlFor="workspace-currency"
                                className="mb-1.5 block text-xs font-semibold text-slate-700 dark:text-slate-300"
                            >
                                Functional (Base) Currency
                            </label>
                            <Combobox
                                id="workspace-currency"
                                options={currencyOptions}
                                value={form.data.functional_currency}
                                ariaLabel="Functional base currency"
                                onChange={(val) => form.setData('functional_currency', val)}
                                placeholder="Select currency..."
                                searchPlaceholder="Search ISO code or currency..."
                            />
                            {form.errors.functional_currency && (
                                <p role="alert" className="mt-1 text-xs text-red-600 dark:text-red-400">
                                    {form.errors.functional_currency}
                                </p>
                            )}
                        </div>

                        <div>
                            <label
                                htmlFor="workspace-timezone"
                                className="mb-1.5 block text-xs font-semibold text-slate-700 dark:text-slate-300"
                            >
                                Reporting Timezone
                            </label>
                            <Combobox
                                id="workspace-timezone"
                                options={timezoneOptions}
                                value={form.data.timezone}
                                ariaLabel="Reporting timezone"
                                onChange={(val) => form.setData('timezone', val)}
                                placeholder="Select timezone..."
                                searchPlaceholder="Search IANA timezone..."
                            />
                            {form.errors.timezone && (
                                <p role="alert" className="mt-1 text-xs text-red-600 dark:text-red-400">
                                    {form.errors.timezone}
                                </p>
                            )}
                        </div>
                    </div>

                    <div className="rounded-xl border border-emerald-200/70 bg-emerald-50/60 p-4 dark:border-emerald-900/50 dark:bg-emerald-950/30">
                        <div className="flex items-start gap-3">
                            <Sparkles className="mt-0.5 h-4 w-4 shrink-0 text-[#2a9d8f]" />
                            <div className="min-w-0 flex-1 text-xs">
                                <div className="font-semibold text-slate-900 dark:text-slate-100">
                                    Functional Currency Preview ({selectedCurrencyMeta.code})
                                </div>
                                <div className="mt-1 flex flex-wrap items-center gap-x-4 gap-y-1 text-slate-600 dark:text-slate-300">
                                    <span className="tabular-figures font-mono font-semibold text-emerald-700 dark:text-emerald-300">
                                        {formatMoney('125430.50', form.data.functional_currency)}
                                    </span>
                                    <span className="inline-flex items-center gap-1 text-[11px] text-slate-500 dark:text-slate-400">
                                        <Globe className="h-3 w-3" />
                                        {form.data.timezone}
                                    </span>
                                </div>
                                <p className="mt-1.5 text-[11px] text-slate-500 dark:text-slate-400">
                                    Foreign-currency transactions convert to {selectedCurrencyMeta.code} with explicit
                                    exchange rates and exact decimal precision.
                                </p>
                            </div>
                        </div>
                    </div>

                    <div className="flex flex-col-reverse gap-2 border-t border-slate-100 pt-4 sm:flex-row sm:justify-end dark:border-slate-800">
                        {workspace && (
                            <Link
                                href={workspacePath(workspace.slug, '/transactions')}
                                className="flex h-10 items-center justify-center rounded-xl border border-slate-200 px-4 text-sm font-medium text-slate-700 transition-colors hover:bg-slate-50 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-app-action-primary)] dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-800"
                            >
                                Cancel
                            </Link>
                        )}
                        <button
                            type="submit"
                            disabled={form.processing || !form.data.name.trim() || !form.data.slug.trim()}
                            className="flex h-10 items-center justify-center rounded-xl bg-gradient-to-r from-[var(--color-app-action-primary)] to-[var(--color-app-action-primary-end)] px-5 text-sm font-semibold text-white shadow-sm transition-opacity hover:opacity-95 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-app-action-primary)] disabled:cursor-not-allowed disabled:opacity-60"
                        >
                            {form.processing ? 'Creating workspace...' : 'Create Workspace'}
                        </button>
                    </div>
                </form>
            </div>
        </div>
    );

    if (workspace) {
        return <AppLayout>{content}</AppLayout>;
    }

    return <div className="app-page-bg min-h-screen py-6">{content}</div>;
}
