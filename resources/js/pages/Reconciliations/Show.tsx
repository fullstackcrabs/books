import { Head, Link, router, usePage } from '@inertiajs/react';
import { ArrowLeft, CheckCircle2, Lock, Search, Upload } from 'lucide-react';
import { useMemo, useState } from 'react';
import {
    canPairLines,
    computeReconciliationSummary,
    RECON_STATUS_LABELS,
    RECON_STATUS_STYLES,
    type ParsedStatementCsvRow,
} from '@/components/reconciliations/helpers';
import { ImportStatementCsvModal } from '@/components/reconciliations/ImportStatementCsvModal';
import { LedgerTransactionsList } from '@/components/reconciliations/LedgerTransactionsList';
import { ReconSummary } from '@/components/reconciliations/ReconSummary';
import { StatementLinesList } from '@/components/reconciliations/StatementLinesList';
import { ConfirmModal } from '@/components/shared/ConfirmModal';
import { useToast } from '@/components/ui/Toast';
import { useWorkspaceRealtime } from '@/hooks/useWorkspaceRealtime';
import { AppLayout } from '@/layouts/AppLayout';
import { canReconcile, workspacePath, type ReconciliationDetail, type SharedProps } from '@/types/books';

interface ReconciliationsShowProps {
    reconciliation: ReconciliationDetail;
}

export default function ReconciliationsShow({ reconciliation }: ReconciliationsShowProps) {
    const { workspace } = usePage<SharedProps>().props;
    const { showToast } = useToast();

    const slug = workspace?.slug ?? 'default';
    const currency = reconciliation.currency_code || workspace?.functional_currency || 'PHP';
    const allowReconcile = canReconcile(workspace?.role);
    const readOnly = !allowReconcile || reconciliation.status !== 'in_progress';

    const [selectedStatementId, setSelectedStatementId] = useState<string | null>(null);
    const [hoveredMatchId, setHoveredMatchId] = useState<string | null>(null);
    const [search, setSearch] = useState('');
    const [matchFilter, setMatchFilter] = useState<'all' | 'unmatched' | 'matched'>('all');
    const [importOpen, setImportOpen] = useState(false);
    const [finalizeOpen, setFinalizeOpen] = useState(false);
    const [isBusy, setIsBusy] = useState(false);

    useWorkspaceRealtime({
        events: [
            'reconciliation.updated',
            'reconciliation.finalized',
            'journal.posted',
            'journal.voided',
            'journal.amended',
        ],
        isDirty: false,
    });

    const summary = useMemo(
        () =>
            computeReconciliationSummary({
                openingBalance: reconciliation.opening_balance,
                statementEndingBalance: reconciliation.statement_ending_balance,
                statementLines: reconciliation.statement_lines,
                ledgerLines: reconciliation.ledger_lines,
                matches: reconciliation.matches,
                currency,
            }),
        [reconciliation, currency],
    );

    const matchedStatementIds = useMemo(
        () => new Set(reconciliation.matches.map((m) => m.statement_line_id)),
        [reconciliation.matches],
    );
    const matchedLedgerIds = useMemo(
        () => new Set(reconciliation.matches.map((m) => m.journal_line_id)),
        [reconciliation.matches],
    );

    const filteredStatementLines = useMemo(() => {
        const q = search.trim().toLowerCase();
        return reconciliation.statement_lines.filter((line) => {
            const isMatched = matchedStatementIds.has(line.id);
            if (matchFilter === 'matched' && !isMatched) return false;
            if (matchFilter === 'unmatched' && isMatched) return false;
            if (q && !`${line.description} ${line.reference ?? ''} ${line.amount}`.toLowerCase().includes(q)) {
                return false;
            }
            return true;
        });
    }, [reconciliation.statement_lines, matchedStatementIds, matchFilter, search]);

    const filteredLedgerLines = useMemo(() => {
        const q = search.trim().toLowerCase();
        return reconciliation.ledger_lines.filter((line) => {
            const isMatched = matchedLedgerIds.has(line.journal_line_id);
            if (matchFilter === 'matched' && !isMatched) return false;
            if (matchFilter === 'unmatched' && isMatched) return false;
            if (
                q &&
                !`${line.entry_number} ${line.description} ${line.party_name ?? ''} ${line.reference ?? ''} ${line.signed_amount}`
                    .toLowerCase()
                    .includes(q)
            ) {
                return false;
            }
            return true;
        });
    }, [reconciliation.ledger_lines, matchedLedgerIds, matchFilter, search]);

    const handleMatchWithSelected = (journalLineId: string) => {
        if (readOnly || !selectedStatementId) return;
        const sl = reconciliation.statement_lines.find((l) => l.id === selectedStatementId);
        const ll = reconciliation.ledger_lines.find((l) => l.journal_line_id === journalLineId);
        if (!sl || !ll) return;
        if (
            matchedLedgerIds.has(journalLineId) ||
            matchedStatementIds.has(selectedStatementId) ||
            sl.status === 'ignored'
        ) {
            return;
        }

        const check = canPairLines(sl, ll, currency);
        if (!check.ok || !check.matchedAmount) {
            showToast(check.reason ?? 'Lines cannot be matched', { icon: 'error' });
            return;
        }

        setIsBusy(true);
        router.post(
            workspacePath(slug, `/reconciliations/${reconciliation.id}/statement-lines/${sl.id}/match`),
            {
                journal_line_ids: [ll.journal_line_id],
            },
            {
                preserveScroll: true,
                onSuccess: () => {
                    setSelectedStatementId(null);
                    showToast('Lines matched & cleared', { icon: 'success' });
                },
                onError: () => showToast('Could not create reconciliation match', { icon: 'error' }),
                onFinish: () => setIsBusy(false),
            },
        );
    };

    const handleUnmatch = (matchId: string) => {
        if (readOnly) return;
        const match = reconciliation.matches.find((m) => m.id === matchId);
        if (!match) return;
        setIsBusy(true);
        router.delete(
            workspacePath(
                slug,
                `/reconciliations/${reconciliation.id}/statement-lines/${match.statement_line_id}/match`,
            ),
            {
                preserveScroll: true,
                onSuccess: () => showToast('Match removed', { icon: 'success' }),
                onError: () => showToast('Could not remove match', { icon: 'error' }),
                onFinish: () => setIsBusy(false),
            },
        );
    };

    const handleImportCsv = (rows: ParsedStatementCsvRow[]) => {
        if (readOnly) return;
        setIsBusy(true);
        router.post(
            workspacePath(slug, `/reconciliations/${reconciliation.id}/statement-lines`),
            { lines: rows.map((r) => ({ ...r })) },
            {
                preserveScroll: true,
                onSuccess: () => {
                    setImportOpen(false);
                    showToast(`Imported ${rows.length} statement lines`, { icon: 'success' });
                },
                onError: () => showToast('Could not import statement lines', { icon: 'error' }),
                onFinish: () => setIsBusy(false),
            },
        );
    };

    const handleFinalize = () => {
        if (readOnly || !summary.isBalanced) return;
        setIsBusy(true);
        router.post(
            workspacePath(slug, `/reconciliations/${reconciliation.id}/finalize`),
            {},
            {
                preserveScroll: true,
                onSuccess: () => {
                    setFinalizeOpen(false);
                    showToast('Reconciliation finalized', { icon: 'success' });
                },
                onError: () => showToast('Could not finalize reconciliation', { icon: 'error' }),
                onFinish: () => setIsBusy(false),
            },
        );
    };

    return (
        <AppLayout>
            <Head title={`Reconcile · ${reconciliation.financial_account_name}`} />
            <div className="min-h-dvh bg-[linear-gradient(135deg,var(--color-app-bg-start)_0%,var(--color-app-bg-mid)_50%,var(--color-app-bg-end)_100%)] p-4 sm:p-6">
                <div className="mx-auto max-w-7xl space-y-4">
                    {/* Top Nav */}
                    <div className="flex flex-wrap items-center justify-between gap-3">
                        <Link
                            href={workspacePath(slug, '/reconciliations')}
                            className="inline-flex items-center gap-1.5 text-sm font-medium text-[var(--color-app-text-navy)] hover:text-[var(--color-app-header-teal)] dark:text-slate-200"
                        >
                            <ArrowLeft className="h-4 w-4" />
                            Back to Reconciliations
                        </Link>

                        <div className="flex items-center gap-2">
                            {!readOnly && (
                                <button
                                    type="button"
                                    disabled={isBusy}
                                    onClick={() => setImportOpen(true)}
                                    className="inline-flex cursor-pointer items-center gap-1.5 rounded-xl border border-slate-200 bg-white/90 px-3.5 py-2 text-xs font-semibold text-slate-700 shadow-xs hover:bg-white dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
                                >
                                    <Upload className="h-3.5 w-3.5 text-[var(--color-app-header-teal)]" />
                                    Import Statement CSV
                                </button>
                            )}
                            {!readOnly && (
                                <button
                                    type="button"
                                    disabled={isBusy || !summary.isBalanced}
                                    onClick={() => setFinalizeOpen(true)}
                                    className="inline-flex cursor-pointer items-center gap-1.5 rounded-xl bg-[var(--color-app-header-teal)] px-4 py-2 text-sm font-semibold text-white shadow-sm hover:bg-[#248f82] disabled:cursor-not-allowed disabled:opacity-50"
                                >
                                    <CheckCircle2 className="h-4 w-4" />
                                    Finalize Reconciliation
                                </button>
                            )}
                        </div>
                    </div>

                    {/* Teal Summary Header */}
                    <div className="overflow-hidden rounded-2xl bg-[var(--color-app-header-teal)] p-5 text-white shadow-[0_4px_24px_rgba(0,0,0,0.1)]">
                        <div className="mb-4 flex flex-wrap items-center justify-between gap-2">
                            <div>
                                <div className="flex items-center gap-2.5">
                                    <h1 className="text-lg font-bold">{reconciliation.financial_account_name}</h1>
                                    <span
                                        className={`rounded-full px-2.5 py-0.5 text-xs font-semibold ${RECON_STATUS_STYLES[reconciliation.status]}`}
                                    >
                                        {RECON_STATUS_LABELS[reconciliation.status]}
                                    </span>
                                </div>
                                <p className="tabular-figures mt-0.5 font-mono text-xs text-white/80">
                                    Statement period {reconciliation.statement_start_date} →{' '}
                                    {reconciliation.statement_end_date} · {currency}
                                </p>
                            </div>
                            {reconciliation.status === 'completed' && (
                                <div className="inline-flex items-center gap-1.5 rounded-full bg-white/15 px-3 py-1 text-xs font-medium">
                                    <Lock className="h-3.5 w-3.5" />
                                    Finalized — cleared ledger lines are locked
                                </div>
                            )}
                        </div>

                        <ReconSummary accountKind={reconciliation.account_kind} currency={currency} summary={summary} />
                    </div>

                    {/* Filter Bar */}
                    <div className="flex flex-wrap items-center justify-between gap-3 rounded-2xl bg-[var(--color-app-card)] px-4 py-3 shadow-xs">
                        <div className="relative min-w-[220px] flex-1">
                            <Search className="pointer-events-none absolute top-1/2 left-3 h-4 w-4 -translate-y-1/2 text-slate-400" />
                            <input
                                type="text"
                                value={search}
                                onChange={(e) => setSearch(e.target.value)}
                                placeholder="Filter statement or ledger lines by description, ref, or amount…"
                                className="w-full rounded-lg border border-slate-200 bg-white py-1.5 pr-3 pl-9 text-sm text-slate-900 outline-none focus:border-[var(--color-app-header-teal)] dark:border-slate-700 dark:bg-slate-800 dark:text-slate-100"
                            />
                        </div>

                        <div className="inline-flex rounded-xl bg-slate-100 p-1 dark:bg-slate-800">
                            {(['all', 'unmatched', 'matched'] as const).map((tab) => (
                                <button
                                    key={tab}
                                    type="button"
                                    onClick={() => setMatchFilter(tab)}
                                    className={`cursor-pointer rounded-lg px-3 py-1 text-xs font-semibold capitalize transition-colors ${
                                        matchFilter === tab
                                            ? 'bg-white text-slate-900 shadow-xs dark:bg-slate-700 dark:text-white'
                                            : 'text-slate-600 hover:text-slate-900 dark:text-slate-400'
                                    }`}
                                >
                                    {tab}
                                </button>
                            ))}
                        </div>
                    </div>

                    {/* Side-by-Side Matching Workspace */}
                    <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
                        <StatementLinesList
                            lines={filteredStatementLines}
                            matches={reconciliation.matches}
                            currency={currency}
                            selectedStatementId={selectedStatementId}
                            hoveredMatchId={hoveredMatchId}
                            readOnly={readOnly}
                            onSelect={(id) => setSelectedStatementId((prev) => (prev === id ? null : id))}
                            onHoverMatch={setHoveredMatchId}
                            onUnmatch={handleUnmatch}
                        />
                        <LedgerTransactionsList
                            lines={filteredLedgerLines}
                            matches={reconciliation.matches}
                            currency={currency}
                            selectedStatementId={selectedStatementId}
                            hoveredMatchId={hoveredMatchId}
                            readOnly={readOnly}
                            onMatchWithSelected={handleMatchWithSelected}
                            onHoverMatch={setHoveredMatchId}
                            onUnmatch={handleUnmatch}
                        />
                    </div>
                </div>
            </div>

            <ImportStatementCsvModal
                open={importOpen}
                onClose={() => setImportOpen(false)}
                onImport={handleImportCsv}
                isBusy={isBusy}
            />

            <ConfirmModal
                open={finalizeOpen}
                onCancel={() => setFinalizeOpen(false)}
                onConfirm={handleFinalize}
                title="Finalize reconciliation?"
                message="Finalizing locks all cleared journal lines against voiding or amendment until the reconciliation is reopened."
                confirmLabel="Finalize Reconciliation"
                isLoading={isBusy}
            />
        </AppLayout>
    );
}
