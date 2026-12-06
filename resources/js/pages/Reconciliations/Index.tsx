import { Head, Link, router, usePage } from '@inertiajs/react';
import {
    CalendarClock,
    CheckCircle2,
    ChevronLeft,
    ChevronRight,
    Clock,
    FileText,
    Landmark,
    Pencil,
    Plus,
    Scale,
} from 'lucide-react';
import { useEffect, useMemo, useState } from 'react';
import { RECON_STATUS_LABELS, RECON_STATUS_STYLES } from '@/components/reconciliations/helpers';
import SmartStatementUploadCard from '@/components/reconciliations/SmartStatementUploadCard';
import { ManageCloseModal } from '@/components/shared/ManageCloseModal';
import { inputClass, labelClass } from '@/components/transactions/constants';
import { normalizeDecimalString, safeMoneyToMinorUnits, todayInTimezone } from '@/components/transactions/helpers';
import { Modal } from '@/components/ui/Modal';
import { useToast } from '@/components/ui/Toast';
import { AppLayout } from '@/layouts/AppLayout';
import { getCsrfHeaders } from '@/lib/csrf';
import { CURRENCY_MAP, formatMoney, getCurrencyMeta } from '@/lib/money';
import {
    canClosePeriod,
    canManageAccounts,
    canReconcile,
    workspacePath,
    type AccountItem,
    type FinancialAccountOption,
    type ReconciliationSummary,
    type SharedProps,
} from '@/types/books';

type FinancialAccountKind = FinancialAccountOption['account_kind'];

interface ReconciliationsIndexProps {
    reconciliations?: ReconciliationSummary[];
    financialAccounts?: FinancialAccountOption[];
    accounts?: AccountItem[];
    year?: number;
}

const EMPTY_RECONS: ReconciliationSummary[] = [];
const EMPTY_ACCOUNTS: FinancialAccountOption[] = [];
const EMPTY_COA_ACCOUNTS: AccountItem[] = [];
const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
const CURRENCY_OPTIONS = Object.values(CURRENCY_MAP);
const ACCOUNT_KINDS: Array<{ value: FinancialAccountKind; label: string }> = [
    { value: 'bank', label: 'Bank Account' },
    { value: 'cash', label: 'Cash on Hand' },
    { value: 'ewallet', label: 'E-Wallet' },
    { value: 'credit_card', label: 'Credit Card' },
    { value: 'other', label: 'Other' },
];

export default function ReconciliationsIndex({
    reconciliations = EMPTY_RECONS,
    financialAccounts = EMPTY_ACCOUNTS,
    accounts = EMPTY_COA_ACCOUNTS,
    year,
}: ReconciliationsIndexProps) {
    const { workspace } = usePage<SharedProps>().props;
    const { showToast } = useToast();

    const slug = workspace?.slug ?? 'default';
    const currency = workspace?.functional_currency ?? 'PHP';
    const allowReconcile = canReconcile(workspace?.role);
    const allowClosePeriod = canClosePeriod(workspace?.role);
    const allowManageAccounts = canManageAccounts(workspace?.role);

    const today = todayInTimezone(workspace?.timezone);
    const activeYear = year ?? Number.parseInt(today.slice(0, 4), 10);

    const [startOpen, setStartOpen] = useState(false);
    const [closeModalOpen, setCloseModalOpen] = useState(false);
    const [faModalOpen, setFaModalOpen] = useState(false);
    const [editingFa, setEditingFa] = useState<FinancialAccountOption | null>(null);
    const [coaOptions, setCoaOptions] = useState<AccountItem[]>(accounts);
    const [faAccountId, setFaAccountId] = useState('');
    const [faName, setFaName] = useState('');
    const [faInstitution, setFaInstitution] = useState('');
    const [faMask, setFaMask] = useState('');
    const [faKind, setFaKind] = useState<FinancialAccountKind>('bank');
    const [faCurrency, setFaCurrency] = useState(currency);
    const [accountId, setAccountId] = useState(financialAccounts[0]?.id ?? '');
    const [startDate, setStartDate] = useState(`${today.slice(0, 7)}-01`);
    const [endDate, setEndDate] = useState(today);
    const [endingBalance, setEndingBalance] = useState('');
    const [isBusy, setIsBusy] = useState(false);

    useEffect(() => {
        setCoaOptions(accounts);
    }, [accounts]);

    useEffect(() => {
        if (financialAccounts.length === 0) {
            setAccountId('');
            return;
        }
        if (!accountId || !financialAccounts.some((a) => a.id === accountId)) {
            setAccountId(financialAccounts[0].id);
        }
    }, [financialAccounts, accountId]);

    useEffect(() => {
        if (!faModalOpen || editingFa || !slug || coaOptions.length > 0) return;
        let cancelled = false;
        void fetch(workspacePath(slug, '/accounts'), {
            credentials: 'same-origin',
            headers: { Accept: 'application/json' },
        })
            .then((res) => (res.ok ? (res.json() as Promise<{ accounts?: AccountItem[] }>) : null))
            .then((data) => {
                if (!cancelled && data?.accounts) {
                    setCoaOptions(data.accounts);
                }
            })
            .catch(() => {});
        return () => {
            cancelled = true;
        };
    }, [faModalOpen, editingFa, slug, coaOptions.length]);

    const linkedCoaIds = useMemo(
        () => new Set(financialAccounts.map((f) => f.account_id).filter((id): id is string => Boolean(id))),
        [financialAccounts],
    );

    const expectedCoaType = faKind === 'credit_card' ? 'liability' : 'asset';

    const linkableCoaAccounts = useMemo(
        () => coaOptions.filter((a) => a.is_active && !linkedCoaIds.has(a.id) && a.account_type === expectedCoaType),
        [coaOptions, linkedCoaIds, expectedCoaType],
    );

    useEffect(() => {
        if (!faModalOpen || editingFa) return;
        if (faAccountId && !linkableCoaAccounts.some((a) => a.id === faAccountId)) {
            setFaAccountId('');
        }
    }, [faModalOpen, editingFa, linkableCoaAccounts, faAccountId]);

    const closedThrough = workspace?.closed_through ?? null;
    const selectedAccountOpenRecon = useMemo(
        () =>
            reconciliations.find(
                (r) =>
                    r.financial_account_id === accountId &&
                    r.status === 'in_progress' &&
                    (!closedThrough || r.statement_end_date > closedThrough),
            ) ?? null,
        [reconciliations, accountId, closedThrough],
    );

    const openCreateFinancialAccount = () => {
        setEditingFa(null);
        setFaAccountId(linkableCoaAccounts[0]?.id ?? '');
        setFaName('');
        setFaInstitution('');
        setFaMask('');
        setFaKind('bank');
        setFaCurrency(currency);
        setFaModalOpen(true);
    };

    const openEditFinancialAccount = (fa: FinancialAccountOption) => {
        setEditingFa(fa);
        setFaAccountId(fa.account_id ?? '');
        setFaName(fa.name);
        setFaInstitution(fa.institution_name ?? '');
        setFaMask(fa.account_mask ?? '');
        setFaKind(fa.account_kind);
        setFaCurrency(fa.currency_code || currency);
        setFaModalOpen(true);
    };

    const handleSaveFinancialAccount = async (e: React.FormEvent) => {
        e.preventDefault();
        if (!allowManageAccounts || !faName.trim() || (!editingFa && !faAccountId)) return;
        setIsBusy(true);
        try {
            const url = editingFa
                ? workspacePath(slug, `/financial-accounts/${editingFa.id}`)
                : workspacePath(slug, '/financial-accounts');
            const payload = editingFa
                ? {
                      name: faName.trim(),
                      institution_name: faInstitution.trim() || null,
                      account_mask: faMask.trim() || null,
                  }
                : {
                      account_id: faAccountId,
                      name: faName.trim(),
                      institution_name: faInstitution.trim() || null,
                      account_mask: faMask.trim() || null,
                      account_kind: faKind,
                      currency_code: faCurrency,
                  };
            const res = await fetch(url, {
                method: editingFa ? 'PUT' : 'POST',
                credentials: 'same-origin',
                headers: {
                    'Content-Type': 'application/json',
                    Accept: 'application/json',
                    ...getCsrfHeaders(),
                },
                body: JSON.stringify(payload),
            });
            if (!res.ok) throw new Error(`HTTP ${res.status}`);
            setFaModalOpen(false);
            showToast(editingFa ? 'Financial account updated' : 'Financial account linked', { icon: 'success' });
            router.reload({ preserveUrl: true });
        } catch {
            showToast('Could not save financial account', { icon: 'error' });
        } finally {
            setIsBusy(false);
        }
    };

    const matrixByAccount = useMemo(() => {
        const map = new Map<string, Map<number, ReconciliationSummary>>();
        for (const r of reconciliations) {
            if (!r.statement_end_date.startsWith(String(activeYear))) continue;
            const monthIdx = Number.parseInt(r.statement_end_date.slice(5, 7), 10) - 1;
            if (monthIdx < 0 || monthIdx > 11) continue;
            const row = map.get(r.financial_account_id) ?? new Map<number, ReconciliationSummary>();
            row.set(monthIdx, r);
            map.set(r.financial_account_id, row);
        }
        return map;
    }, [reconciliations, activeYear]);

    const handleStartReconciliation = async (e: React.FormEvent) => {
        e.preventDefault();
        if (
            !allowReconcile ||
            !accountId ||
            selectedAccountOpenRecon ||
            !startDate ||
            !endDate ||
            !endingBalance.trim()
        ) {
            return;
        }
        setIsBusy(true);
        try {
            const res = await fetch(workspacePath(slug, '/reconciliations'), {
                method: 'POST',
                credentials: 'same-origin',
                headers: {
                    'Content-Type': 'application/json',
                    Accept: 'application/json',
                    ...getCsrfHeaders(),
                },
                body: JSON.stringify({
                    financial_account_id: accountId,
                    statement_start_date: startDate,
                    statement_end_date: endDate,
                    statement_ending_balance: normalizeDecimalString(endingBalance),
                }),
            });
            if (!res.ok) throw new Error(`HTTP ${res.status}`);
            setStartOpen(false);
            setEndingBalance('');
            showToast('Reconciliation session started', { icon: 'success' });
            router.reload({ preserveUrl: true });
        } catch {
            showToast('Could not start reconciliation', { icon: 'error' });
        } finally {
            setIsBusy(false);
        }
    };

    const handleYearChange = (nextYear: number) => {
        router.get(
            workspacePath(slug, '/reconciliations'),
            { year: nextYear },
            { preserveState: true, preserveScroll: true },
        );
    };

    const openStartForAccountMonth = (faId: string, monthIndex: number) => {
        const monthStr = String(monthIndex + 1).padStart(2, '0');
        const lastDay = new Date(activeYear, monthIndex + 1, 0).getDate();
        setAccountId(faId);
        setStartDate(`${activeYear}-${monthStr}-01`);
        setEndDate(`${activeYear}-${monthStr}-${String(lastDay).padStart(2, '0')}`);
        setEndingBalance('');
        setStartOpen(true);
    };

    const completedCount = reconciliations.filter((r) => r.status === 'completed').length;
    const inProgressCount = reconciliations.filter((r) => r.status === 'in_progress').length;

    return (
        <AppLayout>
            <Head title="Reconciliations" />
            <div className="min-h-dvh bg-[linear-gradient(135deg,var(--color-app-bg-start)_0%,var(--color-app-bg-mid)_50%,var(--color-app-bg-end)_100%)] p-4 sm:p-6">
                <div className="mx-auto max-w-7xl space-y-5">
                    {/* Header */}
                    <div className="flex flex-wrap items-center justify-between gap-3">
                        <div>
                            <h1 className="text-xl font-bold text-[var(--color-app-text-navy)] dark:text-slate-100">
                                Bank &amp; Account Reconciliations
                            </h1>
                            <p className="text-xs text-slate-600 dark:text-slate-400">
                                {workspace?.name ?? 'Workspace'} · {activeYear} reconciliation matrix
                                {workspace?.closed_through ? ` · Books closed through ${workspace.closed_through}` : ''}
                            </p>
                        </div>

                        <div className="flex flex-wrap items-center gap-2">
                            {allowManageAccounts && (
                                <button
                                    type="button"
                                    onClick={openCreateFinancialAccount}
                                    className="inline-flex cursor-pointer items-center gap-1.5 rounded-xl border border-slate-200 bg-white/90 px-3.5 py-2 text-xs font-semibold text-slate-700 shadow-xs hover:bg-white dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
                                >
                                    <Landmark className="h-3.5 w-3.5 text-[var(--color-app-header-teal)]" />
                                    Link Bank / Cash Account
                                </button>
                            )}
                            {allowClosePeriod && (
                                <button
                                    type="button"
                                    onClick={() => setCloseModalOpen(true)}
                                    className="inline-flex cursor-pointer items-center gap-1.5 rounded-xl border border-slate-200 bg-white/90 px-3.5 py-2 text-xs font-semibold text-slate-700 shadow-xs hover:bg-white dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
                                >
                                    <CalendarClock className="h-3.5 w-3.5 text-[var(--color-app-header-teal)]" />
                                    Period Lock
                                </button>
                            )}
                            {allowReconcile && (
                                <button
                                    type="button"
                                    onClick={() => setStartOpen(true)}
                                    className="inline-flex cursor-pointer items-center gap-1.5 rounded-xl bg-[var(--color-app-header-teal)] px-4 py-2 text-sm font-semibold text-white shadow-sm transition-colors hover:bg-[#248f82]"
                                >
                                    <Plus className="h-4 w-4" />
                                    Start Reconciliation
                                </button>
                            )}
                        </div>
                    </div>

                    {/* Summary Tiles */}
                    <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
                        <div className="rounded-2xl border border-slate-200/80 bg-[var(--color-app-card)] p-4 shadow-xs dark:border-slate-700">
                            <div className="flex items-center gap-2 text-xs font-semibold text-slate-500 dark:text-slate-400">
                                <Landmark className="h-4 w-4 text-[var(--color-app-header-teal)]" />
                                Financial Accounts
                            </div>
                            <div className="tabular-figures mt-1.5 text-2xl font-bold text-slate-900 dark:text-white">
                                {financialAccounts.length}
                            </div>
                        </div>
                        <div className="rounded-2xl border border-slate-200/80 bg-[var(--color-app-card)] p-4 shadow-xs dark:border-slate-700">
                            <div className="flex items-center gap-2 text-xs font-semibold text-slate-500 dark:text-slate-400">
                                <Clock className="h-4 w-4 text-amber-500" />
                                In Progress
                            </div>
                            <div className="tabular-figures mt-1.5 text-2xl font-bold text-amber-600 dark:text-amber-400">
                                {inProgressCount}
                            </div>
                        </div>
                        <div className="rounded-2xl border border-slate-200/80 bg-[var(--color-app-card)] p-4 shadow-xs dark:border-slate-700">
                            <div className="flex items-center gap-2 text-xs font-semibold text-slate-500 dark:text-slate-400">
                                <CheckCircle2 className="h-4 w-4 text-emerald-500" />
                                Finalized ({activeYear})
                            </div>
                            <div className="tabular-figures mt-1.5 text-2xl font-bold text-emerald-600 dark:text-emerald-400">
                                {completedCount}
                            </div>
                        </div>
                    </div>

                    {/* Drag-Drop Smart Statement Upload */}
                    {allowReconcile && financialAccounts.length > 0 && (
                        <SmartStatementUploadCard
                            slug={slug}
                            financialAccounts={financialAccounts}
                            reconciliations={reconciliations}
                        />
                    )}

                    {/* 12-Month Matrix Card */}
                    <div className="overflow-hidden rounded-2xl bg-[var(--color-app-card)] shadow-[0_4px_24px_rgba(0,0,0,0.08)]">
                        <div className="flex flex-wrap items-center justify-between gap-2 bg-[var(--color-app-header-teal)] px-5 py-3.5 text-white">
                            <div className="flex items-center gap-3">
                                <div className="flex items-center gap-2">
                                    <Scale className="h-4 w-4" />
                                    <span className="text-sm font-semibold">
                                        {activeYear} Monthly Reconciliation Status
                                    </span>
                                </div>
                                <div
                                    data-recon-year-switcher
                                    className="inline-flex items-center gap-0.5 rounded-lg bg-white/15 px-1 py-0.5 text-xs font-semibold"
                                >
                                    <button
                                        type="button"
                                        onClick={() => handleYearChange(activeYear - 1)}
                                        aria-label="Previous year"
                                        className="cursor-pointer rounded p-0.5 hover:bg-white/20"
                                    >
                                        <ChevronLeft className="h-3.5 w-3.5" />
                                    </button>
                                    <span className="tabular-figures px-1.5 font-mono">{activeYear}</span>
                                    <button
                                        type="button"
                                        onClick={() => handleYearChange(activeYear + 1)}
                                        aria-label="Next year"
                                        className="cursor-pointer rounded p-0.5 hover:bg-white/20"
                                    >
                                        <ChevronRight className="h-3.5 w-3.5" />
                                    </button>
                                </div>
                            </div>
                            <div className="flex items-center gap-3 text-[11px] text-white/85">
                                <span className="inline-flex items-center gap-1">
                                    <span className="h-2 w-2 rounded-full bg-emerald-300" /> Finalized
                                </span>
                                <span className="inline-flex items-center gap-1">
                                    <span className="h-2 w-2 rounded-full bg-amber-300" /> In Progress
                                </span>
                                <span className="inline-flex items-center gap-1">
                                    <FileText className="h-3 w-3 text-white/90" /> Statement attached
                                </span>
                            </div>
                        </div>

                        <div className="scroll-x-shadow overflow-x-auto">
                            <table className="w-full min-w-[780px] border-collapse text-sm">
                                <thead>
                                    <tr className="border-b border-slate-200 bg-slate-50/70 text-[11px] font-semibold tracking-wider text-slate-500 uppercase dark:border-slate-700 dark:bg-slate-800/60 dark:text-slate-400">
                                        <th className="px-4 py-2.5 text-left">Account</th>
                                        {MONTHS.map((m) => (
                                            <th key={m} className="px-2 py-2.5 text-center">
                                                {m}
                                            </th>
                                        ))}
                                    </tr>
                                </thead>
                                <tbody className="divide-y divide-slate-100 dark:divide-slate-700/60">
                                    {financialAccounts.length === 0 ? (
                                        <tr>
                                            <td
                                                colSpan={13}
                                                className="px-4 py-10 text-center text-xs text-slate-500 dark:text-slate-400"
                                            >
                                                No bank or credit card accounts configured yet.
                                            </td>
                                        </tr>
                                    ) : (
                                        financialAccounts.map((acct) => {
                                            const row = matrixByAccount.get(acct.id);
                                            return (
                                                <tr
                                                    key={acct.id}
                                                    className="hover:bg-slate-50/60 dark:hover:bg-slate-800/40"
                                                >
                                                    <td className="px-4 py-3">
                                                        <div className="flex items-center gap-1.5">
                                                            <span className="font-semibold text-slate-900 dark:text-slate-100">
                                                                {acct.name}
                                                            </span>
                                                            {allowManageAccounts && (
                                                                <button
                                                                    type="button"
                                                                    aria-label={`Edit ${acct.name}`}
                                                                    title={`Edit ${acct.name}`}
                                                                    onClick={() => openEditFinancialAccount(acct)}
                                                                    className="cursor-pointer rounded p-1 text-slate-400 hover:bg-slate-100 hover:text-slate-700 dark:hover:bg-slate-700 dark:hover:text-slate-200"
                                                                >
                                                                    <Pencil className="h-3 w-3" />
                                                                </button>
                                                            )}
                                                        </div>
                                                        <div className="text-[11px] text-slate-500 dark:text-slate-400">
                                                            {acct.institution_name ? `${acct.institution_name} · ` : ''}
                                                            {acct.account_mask ? `•••• ${acct.account_mask} · ` : ''}
                                                            {acct.currency_code}
                                                        </div>
                                                    </td>
                                                    {MONTHS.map((m, idx) => {
                                                        const cell = row?.get(idx);
                                                        const matchedLines =
                                                            cell?.matched_line_count ?? cell?.matched_count ?? 0;
                                                        const totalLines = cell?.statement_line_count ?? 0;
                                                        const unmatchedLines =
                                                            cell?.unmatched_line_count ??
                                                            Math.max(0, totalLines - matchedLines);
                                                        return (
                                                            <td key={m} className="px-1.5 py-2.5 text-center">
                                                                {cell ? (
                                                                    <Link
                                                                        href={workspacePath(
                                                                            slug,
                                                                            `/reconciliations/${cell.id}`,
                                                                        )}
                                                                        title={
                                                                            totalLines > 0
                                                                                ? `${m} ${activeYear} — ${RECON_STATUS_LABELS[cell.status]} (${matchedLines}/${totalLines} matched${
                                                                                      unmatchedLines > 0
                                                                                          ? `, ${unmatchedLines} left`
                                                                                          : ''
                                                                                  }${cell.has_statement_document ? ', statement attached' : ''})`
                                                                                : `${m} ${activeYear} — ${RECON_STATUS_LABELS[cell.status]}`
                                                                        }
                                                                        className={`mx-auto inline-flex min-w-[44px] flex-col items-center justify-center rounded-lg px-1.5 py-1 transition-transform hover:scale-105 ${
                                                                            cell.status === 'completed'
                                                                                ? 'bg-emerald-100/90 text-emerald-800 dark:bg-emerald-900/40 dark:text-emerald-300'
                                                                                : 'bg-amber-100/90 text-amber-800 dark:bg-amber-900/40 dark:text-amber-300'
                                                                        }`}
                                                                    >
                                                                        <span className="inline-flex items-center gap-0.5">
                                                                            {cell.status === 'completed' ? (
                                                                                <CheckCircle2 className="h-3.5 w-3.5" />
                                                                            ) : (
                                                                                <Clock className="h-3 w-3" />
                                                                            )}
                                                                            {cell.has_statement_document && (
                                                                                <FileText className="h-2.5 w-2.5 opacity-75" />
                                                                            )}
                                                                        </span>
                                                                        {totalLines > 0 && (
                                                                            <span className="tabular-figures mt-0.5 font-mono text-[9px] leading-none font-bold">
                                                                                {matchedLines}/{totalLines}
                                                                            </span>
                                                                        )}
                                                                    </Link>
                                                                ) : allowReconcile ? (
                                                                    <button
                                                                        type="button"
                                                                        onClick={() =>
                                                                            openStartForAccountMonth(acct.id, idx)
                                                                        }
                                                                        title={`Start ${m} ${activeYear} reconciliation for ${acct.name}`}
                                                                        aria-label={`Start ${m} ${activeYear} reconciliation for ${acct.name}`}
                                                                        className="mx-auto inline-flex h-6 w-6 cursor-pointer items-center justify-center rounded-full text-slate-300 transition-colors hover:bg-slate-100 hover:text-[var(--color-app-header-teal)] dark:text-slate-600 dark:hover:bg-slate-800 dark:hover:text-teal-300"
                                                                    >
                                                                        <Plus className="h-3 w-3" />
                                                                    </button>
                                                                ) : (
                                                                    <span className="inline-block h-2 w-2 rounded-full bg-slate-200 dark:bg-slate-700" />
                                                                )}
                                                            </td>
                                                        );
                                                    })}
                                                </tr>
                                            );
                                        })
                                    )}
                                </tbody>
                            </table>
                        </div>
                    </div>

                    {/* Recent Sessions */}
                    <div className="overflow-hidden rounded-2xl bg-[var(--color-app-card)] shadow-[0_4px_24px_rgba(0,0,0,0.08)]">
                        <div className="border-b border-slate-200 px-5 py-3.5 dark:border-slate-700">
                            <h2 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                                Reconciliation Sessions
                            </h2>
                        </div>
                        <div className="scroll-x-shadow overflow-x-auto">
                            <table className="w-full min-w-[700px] border-collapse text-sm">
                                <thead>
                                    <tr className="border-b border-slate-200 bg-slate-50/70 text-[11px] font-semibold tracking-wider text-slate-500 uppercase dark:border-slate-700 dark:bg-slate-800/60 dark:text-slate-400">
                                        <th className="px-4 py-2.5 text-left">Account</th>
                                        <th className="px-4 py-2.5 text-left">Statement Period</th>
                                        <th className="px-4 py-2.5 text-left">Status</th>
                                        <th className="px-4 py-2.5 text-right">Statement Balance</th>
                                        <th className="px-4 py-2.5 text-right">Difference</th>
                                    </tr>
                                </thead>
                                <tbody className="divide-y divide-slate-100 dark:divide-slate-700/60">
                                    {reconciliations.length === 0 ? (
                                        <tr>
                                            <td
                                                colSpan={5}
                                                className="px-4 py-10 text-center text-xs text-slate-500 dark:text-slate-400"
                                            >
                                                No reconciliations started yet.
                                            </td>
                                        </tr>
                                    ) : (
                                        reconciliations.map((rec) => {
                                            const recCur = rec.currency_code || currency;
                                            const minor = getCurrencyMeta(recCur).minorUnits;
                                            const diffMinor = safeMoneyToMinorUnits(rec.difference ?? '0', minor);
                                            return (
                                                <tr
                                                    key={rec.id}
                                                    onClick={() =>
                                                        router.visit(workspacePath(slug, `/reconciliations/${rec.id}`))
                                                    }
                                                    className="cursor-pointer transition-colors hover:bg-slate-50/80 dark:hover:bg-slate-800/50"
                                                >
                                                    <td className="px-4 py-3 font-semibold text-slate-900 dark:text-slate-100">
                                                        {rec.financial_account_name}
                                                    </td>
                                                    <td className="tabular-figures px-4 py-3 font-mono text-xs text-slate-600 dark:text-slate-300">
                                                        {rec.statement_start_date} → {rec.statement_end_date}
                                                    </td>
                                                    <td className="px-4 py-3">
                                                        <span
                                                            className={`rounded-full px-2.5 py-0.5 text-xs font-semibold ${RECON_STATUS_STYLES[rec.status]}`}
                                                        >
                                                            {RECON_STATUS_LABELS[rec.status]}
                                                        </span>
                                                    </td>
                                                    <td className="tabular-figures px-4 py-3 text-right font-mono font-semibold text-slate-900 dark:text-slate-100">
                                                        {formatMoney(rec.statement_ending_balance, recCur)}
                                                    </td>
                                                    <td
                                                        className={`tabular-figures px-4 py-3 text-right font-mono font-semibold ${
                                                            diffMinor === 0n
                                                                ? 'text-emerald-600 dark:text-emerald-400'
                                                                : 'text-amber-600 dark:text-amber-400'
                                                        }`}
                                                    >
                                                        {formatMoney(rec.difference ?? '0.00', recCur)}
                                                    </td>
                                                </tr>
                                            );
                                        })
                                    )}
                                </tbody>
                            </table>
                        </div>
                    </div>
                </div>
            </div>

            {/* Start Reconciliation Modal */}
            <Modal open={startOpen} onClose={() => setStartOpen(false)} title="Start Monthly Reconciliation" size="md">
                <form onSubmit={handleStartReconciliation} className="space-y-4">
                    <div>
                        <label htmlFor="recon-acct" className={labelClass}>
                            Financial Account *
                        </label>
                        <select
                            id="recon-acct"
                            value={accountId}
                            onChange={(e) => setAccountId(e.target.value)}
                            required
                            className={inputClass}
                        >
                            {financialAccounts.map((a) => (
                                <option key={a.id} value={a.id}>
                                    {a.name} ({a.currency_code})
                                </option>
                            ))}
                        </select>
                    </div>
                    <div className="grid grid-cols-2 gap-3">
                        <div>
                            <label htmlFor="recon-start" className={labelClass}>
                                Statement Start *
                            </label>
                            <input
                                id="recon-start"
                                type="date"
                                value={startDate}
                                onChange={(e) => setStartDate(e.target.value)}
                                required
                                className={`${inputClass} tabular-figures font-mono`}
                            />
                        </div>
                        <div>
                            <label htmlFor="recon-end" className={labelClass}>
                                Statement End *
                            </label>
                            <input
                                id="recon-end"
                                type="date"
                                value={endDate}
                                min={startDate}
                                onChange={(e) => setEndDate(e.target.value)}
                                required
                                className={`${inputClass} tabular-figures font-mono`}
                            />
                        </div>
                    </div>
                    <div>
                        <label htmlFor="recon-balance" className={labelClass}>
                            Statement Ending Balance *
                        </label>
                        <input
                            id="recon-balance"
                            type="text"
                            inputMode="decimal"
                            value={endingBalance}
                            onChange={(e) => setEndingBalance(e.target.value.replace(/[^0-9.-]/g, ''))}
                            placeholder="0.00"
                            required
                            className={`${inputClass} tabular-figures font-mono`}
                        />
                    </div>
                    {selectedAccountOpenRecon && (
                        <div className="rounded-lg border border-amber-300 bg-amber-50 px-3 py-2 text-xs text-amber-900 dark:border-amber-700/60 dark:bg-amber-950/40 dark:text-amber-200">
                            Finalize the open reconciliation ({selectedAccountOpenRecon.statement_start_date} →{' '}
                            {selectedAccountOpenRecon.statement_end_date}) before starting a new statement period so the
                            opening balance carries forward accurately.
                        </div>
                    )}
                    <div className="flex justify-end gap-2 pt-2">
                        <button
                            type="button"
                            onClick={() => setStartOpen(false)}
                            className="cursor-pointer rounded-lg border border-slate-200 bg-white px-4 py-2 text-sm font-semibold text-slate-700 hover:bg-slate-50 dark:border-slate-600 dark:bg-slate-700 dark:text-slate-200"
                        >
                            Cancel
                        </button>
                        <button
                            type="submit"
                            disabled={
                                isBusy || !accountId || Boolean(selectedAccountOpenRecon) || !endingBalance.trim()
                            }
                            className="cursor-pointer rounded-lg bg-[var(--color-app-header-teal)] px-4 py-2 text-sm font-semibold text-white hover:bg-[#248f82] disabled:cursor-not-allowed disabled:opacity-50"
                        >
                            {isBusy ? 'Starting…' : 'Start Session'}
                        </button>
                    </div>
                </form>
            </Modal>

            <Modal
                open={faModalOpen}
                onClose={() => setFaModalOpen(false)}
                title={editingFa ? `Edit ${editingFa.name}` : 'Link Bank / Cash Financial Account'}
                description="Map a bank, cash, e-wallet, or credit card account to a Chart of Accounts ledger account for reconciliation."
                size="md"
            >
                <form onSubmit={(e) => void handleSaveFinancialAccount(e)} className="space-y-4">
                    {!editingFa && (
                        <div>
                            <label htmlFor="fa-coa" className={labelClass}>
                                Linked Chart of Accounts Entry *
                            </label>
                            <select
                                id="fa-coa"
                                value={faAccountId}
                                onChange={(e) => setFaAccountId(e.target.value)}
                                required
                                className={inputClass}
                            >
                                <option value="">
                                    {linkableCoaAccounts.length === 0
                                        ? `No active unlinked ${expectedCoaType} accounts available`
                                        : `Select active ${expectedCoaType} account…`}
                                </option>
                                {linkableCoaAccounts.map((acc) => (
                                    <option key={acc.id} value={acc.id}>
                                        {acc.account_number ? `${acc.account_number} · ` : ''}
                                        {acc.name} ({acc.account_type})
                                    </option>
                                ))}
                            </select>
                        </div>
                    )}
                    <div>
                        <label htmlFor="fa-name" className={labelClass}>
                            Display Name *
                        </label>
                        <input
                            id="fa-name"
                            type="text"
                            required
                            value={faName}
                            onChange={(e) => setFaName(e.target.value)}
                            placeholder="e.g. BPI Checking Operating"
                            className={inputClass}
                        />
                    </div>
                    <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                        <div>
                            <label htmlFor="fa-inst" className={labelClass}>
                                Institution
                            </label>
                            <input
                                id="fa-inst"
                                type="text"
                                value={faInstitution}
                                onChange={(e) => setFaInstitution(e.target.value)}
                                placeholder="e.g. Bank of the Philippine Islands"
                                className={inputClass}
                            />
                        </div>
                        <div>
                            <label htmlFor="fa-mask" className={labelClass}>
                                Account Last 4
                            </label>
                            <input
                                id="fa-mask"
                                type="text"
                                maxLength={8}
                                value={faMask}
                                onChange={(e) => setFaMask(e.target.value)}
                                placeholder="4821"
                                className={`${inputClass} font-mono`}
                            />
                        </div>
                    </div>
                    {!editingFa && (
                        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                            <div>
                                <label htmlFor="fa-kind" className={labelClass}>
                                    Account Kind *
                                </label>
                                <select
                                    id="fa-kind"
                                    value={faKind}
                                    onChange={(e) => setFaKind(e.target.value as FinancialAccountKind)}
                                    className={inputClass}
                                >
                                    {ACCOUNT_KINDS.map((k) => (
                                        <option key={k.value} value={k.value}>
                                            {k.label}
                                        </option>
                                    ))}
                                </select>
                            </div>
                            <div>
                                <label htmlFor="fa-curr" className={labelClass}>
                                    Currency
                                </label>
                                <select
                                    id="fa-curr"
                                    value={faCurrency}
                                    onChange={(e) => setFaCurrency(e.target.value)}
                                    className={inputClass}
                                >
                                    {CURRENCY_OPTIONS.map((c) => (
                                        <option key={c.code} value={c.code}>
                                            {c.code}
                                        </option>
                                    ))}
                                </select>
                            </div>
                        </div>
                    )}
                    <div className="flex justify-end gap-2 pt-2">
                        <button
                            type="button"
                            onClick={() => setFaModalOpen(false)}
                            className="cursor-pointer rounded-lg border border-slate-200 bg-white px-4 py-2 text-sm font-semibold text-slate-700 hover:bg-slate-50 dark:border-slate-600 dark:bg-slate-700 dark:text-slate-200"
                        >
                            Cancel
                        </button>
                        <button
                            type="submit"
                            disabled={isBusy || !faName.trim() || (!editingFa && !faAccountId)}
                            className="cursor-pointer rounded-lg bg-[var(--color-app-header-teal)] px-4 py-2 text-sm font-semibold text-white hover:bg-[#248f82] disabled:opacity-50"
                        >
                            {isBusy ? 'Saving…' : editingFa ? 'Update Account' : 'Link Account'}
                        </button>
                    </div>
                </form>
            </Modal>

            <ManageCloseModal open={closeModalOpen} onClose={() => setCloseModalOpen(false)} />
        </AppLayout>
    );
}
