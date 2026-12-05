import { Head, Link, router, usePage } from '@inertiajs/react';
import { CalendarClock, CheckCircle2, Clock, Landmark, Plus, Scale } from 'lucide-react';
import { useMemo, useState } from 'react';
import { RECON_STATUS_LABELS, RECON_STATUS_STYLES } from '@/components/reconciliations/helpers';
import { ManageCloseModal } from '@/components/shared/ManageCloseModal';
import { inputClass, labelClass } from '@/components/transactions/constants';
import { normalizeDecimalString, safeMoneyToMinorUnits, todayInTimezone } from '@/components/transactions/helpers';
import { Modal } from '@/components/ui/Modal';
import { useToast } from '@/components/ui/Toast';
import { AppLayout } from '@/layouts/AppLayout';
import { formatMoney, getCurrencyMeta } from '@/lib/money';
import {
    canClosePeriod,
    canReconcile,
    workspacePath,
    type FinancialAccountOption,
    type ReconciliationSummary,
    type SharedProps,
} from '@/types/books';

interface ReconciliationsIndexProps {
    reconciliations?: ReconciliationSummary[];
    financialAccounts?: FinancialAccountOption[];
    year?: number;
}

const EMPTY_RECONS: ReconciliationSummary[] = [];
const EMPTY_ACCOUNTS: FinancialAccountOption[] = [];
const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

export default function ReconciliationsIndex({
    reconciliations = EMPTY_RECONS,
    financialAccounts = EMPTY_ACCOUNTS,
    year,
}: ReconciliationsIndexProps) {
    const { workspace } = usePage<SharedProps>().props;
    const { showToast } = useToast();

    const slug = workspace?.slug ?? 'default';
    const currency = workspace?.functional_currency ?? 'PHP';
    const allowReconcile = canReconcile(workspace?.role);
    const allowClosePeriod = canClosePeriod(workspace?.role);

    const today = todayInTimezone(workspace?.timezone);
    const activeYear = year ?? Number.parseInt(today.slice(0, 4), 10);

    const [startOpen, setStartOpen] = useState(false);
    const [closeModalOpen, setCloseModalOpen] = useState(false);
    const [accountId, setAccountId] = useState(financialAccounts[0]?.id ?? '');
    const [startDate, setStartDate] = useState(`${today.slice(0, 7)}-01`);
    const [endDate, setEndDate] = useState(today);
    const [endingBalance, setEndingBalance] = useState('');
    const [isBusy, setIsBusy] = useState(false);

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

    const handleStartReconciliation = (e: React.FormEvent) => {
        e.preventDefault();
        if (!allowReconcile || !accountId || !startDate || !endDate || !endingBalance.trim()) return;
        setIsBusy(true);
        router.post(
            workspacePath(slug, '/reconciliations'),
            {
                financial_account_id: accountId,
                statement_start_date: startDate,
                statement_end_date: endDate,
                statement_ending_balance: normalizeDecimalString(endingBalance),
            },
            {
                preserveScroll: true,
                onSuccess: () => {
                    setStartOpen(false);
                    setEndingBalance('');
                    showToast('Reconciliation session started', { icon: 'success' });
                },
                onError: () => showToast('Could not start reconciliation', { icon: 'error' }),
                onFinish: () => setIsBusy(false),
            },
        );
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

                        <div className="flex items-center gap-2">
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

                    {/* 12-Month Matrix Card */}
                    <div className="overflow-hidden rounded-2xl bg-[var(--color-app-card)] shadow-[0_4px_24px_rgba(0,0,0,0.08)]">
                        <div className="flex items-center justify-between bg-[var(--color-app-header-teal)] px-5 py-3.5 text-white">
                            <div className="flex items-center gap-2">
                                <Scale className="h-4 w-4" />
                                <span className="text-sm font-semibold">
                                    {activeYear} Monthly Reconciliation Status
                                </span>
                            </div>
                            <div className="flex items-center gap-3 text-[11px] text-white/85">
                                <span className="inline-flex items-center gap-1">
                                    <span className="h-2 w-2 rounded-full bg-emerald-300" /> Finalized
                                </span>
                                <span className="inline-flex items-center gap-1">
                                    <span className="h-2 w-2 rounded-full bg-amber-300" /> In Progress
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
                                                        <div className="font-semibold text-slate-900 dark:text-slate-100">
                                                            {acct.name}
                                                        </div>
                                                        <div className="text-[11px] text-slate-500 dark:text-slate-400">
                                                            {acct.institution_name ? `${acct.institution_name} · ` : ''}
                                                            {acct.account_mask ? `•••• ${acct.account_mask} · ` : ''}
                                                            {acct.currency_code}
                                                        </div>
                                                    </td>
                                                    {MONTHS.map((m, idx) => {
                                                        const cell = row?.get(idx);
                                                        return (
                                                            <td key={m} className="px-2 py-3 text-center">
                                                                {cell ? (
                                                                    <Link
                                                                        href={workspacePath(
                                                                            slug,
                                                                            `/reconciliations/${cell.id}`,
                                                                        )}
                                                                        title={`${m} ${activeYear} — ${RECON_STATUS_LABELS[cell.status]}`}
                                                                        className={`mx-auto inline-flex h-7 w-7 items-center justify-center rounded-full transition-transform hover:scale-110 ${
                                                                            cell.status === 'completed'
                                                                                ? 'bg-emerald-100 text-emerald-700 dark:bg-emerald-900/40 dark:text-emerald-300'
                                                                                : 'bg-amber-100 text-amber-700 dark:bg-amber-900/40 dark:text-amber-300'
                                                                        }`}
                                                                    >
                                                                        {cell.status === 'completed' ? (
                                                                            <CheckCircle2 className="h-4 w-4" />
                                                                        ) : (
                                                                            <Clock className="h-3.5 w-3.5" />
                                                                        )}
                                                                    </Link>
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
                            disabled={isBusy || !accountId || !endingBalance.trim()}
                            className="cursor-pointer rounded-lg bg-[var(--color-app-header-teal)] px-4 py-2 text-sm font-semibold text-white hover:bg-[#248f82] disabled:cursor-not-allowed disabled:opacity-50"
                        >
                            {isBusy ? 'Starting…' : 'Start Session'}
                        </button>
                    </div>
                </form>
            </Modal>

            <ManageCloseModal open={closeModalOpen} onClose={() => setCloseModalOpen(false)} />
        </AppLayout>
    );
}
