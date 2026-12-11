import { Head, usePage } from '@inertiajs/react';
import {
    AlertTriangle,
    ArrowDownLeft,
    ArrowUpRight,
    FileText,
    Files,
    Inbox,
    Info,
    RefreshCw,
    Rows3,
    ShieldAlert,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { fetchWorkspaceJson } from '@/components/review/api';
import { ExtractionRowBadges } from '@/components/review/ExtractionEvidencePanel';
import { EnvelopeInspector, ItemInspector } from '@/components/review/IngestionInspectors';
import type { IngestionCompatibilityState } from '@/components/review/BankCommitPanel';
import {
    EmptyValue,
    ErrorPanel,
    formatBytes,
    formatDateTime,
    SkeletonRows,
    StateBadge,
} from '@/components/review/ingestionUi';
import ManualCsvUploadCard from '@/components/review/ManualCsvUploadCard';
import { AppLayout } from '@/layouts/AppLayout';
import { formatMoney } from '@/lib/money';
import type {
    AccountItem,
    FinancialAccountOption,
    IngestionEnvelope,
    IngestionItem,
    IngestionItemDetail,
    SharedProps,
} from '@/types/books';

interface ReviewTransactionsProps {
    can_upload?: boolean;
    [key: string]: unknown;
}

interface EnvelopesResponse {
    envelopes: IngestionEnvelope[];
}

interface ItemsResponse {
    items: IngestionItem[];
}

interface FinancialAccountsResponse {
    financial_accounts: FinancialAccountOption[];
}

interface AccountsResponse {
    accounts: AccountItem[];
}

function settledError<T>(result: PromiseSettledResult<T>): string | null {
    return result.status === 'rejected'
        ? result.reason instanceof Error
            ? result.reason.message
            : String(result.reason)
        : null;
}

function settle<T>(promise: Promise<T>): Promise<PromiseSettledResult<T>> {
    return promise.then(
        (value) => ({ status: 'fulfilled' as const, value }),
        (reason) => ({ status: 'rejected' as const, reason }),
    );
}

export default function ReviewTransactions({ can_upload: canUpload = false }: ReviewTransactionsProps) {
    const page = usePage<SharedProps>();
    const workspace = page.props.workspace;
    const slug = workspace?.slug ?? '';

    const [financialAccounts, setFinancialAccounts] = useState<FinancialAccountOption[] | null>(null);
    const [accountsError, setAccountsError] = useState<string | null>(null);
    const [ledgerAccounts, setLedgerAccounts] = useState<AccountItem[] | null>(null);
    const [ledgerAccountsError, setLedgerAccountsError] = useState<string | null>(null);
    const [compatibility, setCompatibility] = useState<IngestionCompatibilityState | null>(null);
    const [compatibilityError, setCompatibilityError] = useState<string | null>(null);
    const [envelopes, setEnvelopes] = useState<IngestionEnvelope[] | null>(null);
    const [items, setItems] = useState<IngestionItem[] | null>(null);
    const [selectedItems, setSelectedItems] = useState<IngestionItem[] | null>(null);
    const [selectedItemsScope, setSelectedItemsScope] = useState<string | null>(null);
    const [queueError, setQueueError] = useState<string | null>(null);
    const [loading, setLoading] = useState(true);
    const [refreshing, setRefreshing] = useState(false);
    const [selectedEnvelopeId, setSelectedEnvelopeId] = useState<string>('all');
    const [inspectedEnvelope, setInspectedEnvelope] = useState<IngestionEnvelope | null>(null);
    const [inspectedItem, setInspectedItem] = useState<IngestionItem | null>(null);
    const loadSequenceRef = useRef(0);

    const load = useCallback(
        async (initial = false, envelopeScope = 'all') => {
            if (!slug) return;
            const sequence = ++loadSequenceRef.current;
            if (initial) setLoading(true);
            setRefreshing(true);
            setQueueError(null);
            setAccountsError(null);
            setLedgerAccountsError(null);
            setCompatibilityError(null);
            const scopedItemsPath =
                envelopeScope === 'all'
                    ? null
                    : `/ingestion/items?envelope_id=${encodeURIComponent(envelopeScope)}&limit=500`;
            const [
                accountsResult,
                ledgerAccountsResult,
                compatibilityResult,
                envelopesResult,
                itemsResult,
                scopedItemsResult,
            ] = await Promise.all([
                settle(fetchWorkspaceJson<FinancialAccountsResponse>(slug, '/financial-accounts')),
                settle(fetchWorkspaceJson<AccountsResponse>(slug, '/accounts')),
                settle(fetchWorkspaceJson<IngestionCompatibilityState>(slug, '/ingestion/compatibility')),
                settle(fetchWorkspaceJson<EnvelopesResponse>(slug, '/ingestion/envelopes?limit=100')),
                settle(fetchWorkspaceJson<ItemsResponse>(slug, '/ingestion/items?limit=500')),
                scopedItemsPath
                    ? settle(fetchWorkspaceJson<ItemsResponse>(slug, scopedItemsPath))
                    : Promise.resolve(null),
            ]);

            if (sequence !== loadSequenceRef.current) return;

            const accountsFailure = settledError(accountsResult);
            if (accountsResult.status === 'fulfilled') {
                setFinancialAccounts(accountsResult.value.financial_accounts);
            } else {
                setFinancialAccounts([]);
                setAccountsError(accountsFailure);
            }

            if (ledgerAccountsResult.status === 'fulfilled') {
                setLedgerAccounts(ledgerAccountsResult.value.accounts);
                setLedgerAccountsError(null);
            } else {
                setLedgerAccounts([]);
                setLedgerAccountsError(settledError(ledgerAccountsResult));
            }
            if (compatibilityResult.status === 'fulfilled') {
                setCompatibility(compatibilityResult.value);
                setCompatibilityError(null);
            } else {
                setCompatibility(null);
                setCompatibilityError(settledError(compatibilityResult));
            }

            const queueFailures = [
                settledError(envelopesResult),
                settledError(itemsResult),
                scopedItemsResult ? settledError(scopedItemsResult) : null,
            ].filter((message): message is string => Boolean(message));
            if (envelopesResult.status === 'fulfilled') {
                setEnvelopes(envelopesResult.value.envelopes);
            } else {
                setEnvelopes([]);
            }
            if (itemsResult.status === 'fulfilled') {
                setItems(itemsResult.value.items);
            } else {
                setItems([]);
            }
            if (scopedItemsResult?.status === 'fulfilled') {
                setSelectedItems(scopedItemsResult.value.items);
                setSelectedItemsScope(envelopeScope);
            } else if (scopedItemsResult) {
                setSelectedItems([]);
                setSelectedItemsScope(envelopeScope);
            } else {
                setSelectedItems(null);
                setSelectedItemsScope(null);
            }
            if (queueFailures.length > 0) {
                setQueueError(queueFailures.join(' '));
            }
            setLoading(false);
            setRefreshing(false);
        },
        [slug],
    );

    useEffect(() => {
        void load(true);
    }, [load]);

    const envelopeById = useMemo(
        () => new Map((envelopes ?? []).map((envelope) => [envelope.id, envelope])),
        [envelopes],
    );
    const selectedEnvelope = selectedEnvelopeId === 'all' ? null : (envelopeById.get(selectedEnvelopeId) ?? null);

    useEffect(() => {
        if (!refreshing && selectedEnvelopeId !== 'all' && envelopes && !envelopeById.has(selectedEnvelopeId)) {
            setSelectedEnvelopeId('all');
        }
    }, [envelopes, envelopeById, refreshing, selectedEnvelopeId]);

    useEffect(() => {
        if (selectedEnvelopeId === 'all') {
            setSelectedItems(null);
            setSelectedItemsScope(null);
            return;
        }
        if (!loading && selectedItemsScope !== selectedEnvelopeId) {
            void load(false, selectedEnvelopeId);
        }
    }, [load, loading, selectedEnvelopeId, selectedItemsScope]);

    const selectedRowsLoading = selectedEnvelopeId !== 'all' && selectedItemsScope !== selectedEnvelopeId;
    const rowsLoading = loading || selectedRowsLoading;

    const requestedItemId = useMemo(() => {
        const queryIndex = page.url.indexOf('?');
        if (queryIndex < 0) return null;
        return new URLSearchParams(page.url.slice(queryIndex + 1)).get('item');
    }, [page.url]);
    const appliedItemQueryRef = useRef<string | null>(null);

    useEffect(() => {
        if (!requestedItemId || !slug || appliedItemQueryRef.current === `${page.url}:${requestedItemId}`) return;
        const inline =
            items?.find((item) => item.id === requestedItemId) ??
            selectedItems?.find((item) => item.id === requestedItemId);
        if (inline) {
            appliedItemQueryRef.current = `${page.url}:${requestedItemId}`;
            setInspectedItem(inline);
            return;
        }
        if (loading) return;
        let cancelled = false;
        fetchWorkspaceJson<IngestionItemDetail>(slug, `/ingestion/items/${encodeURIComponent(requestedItemId)}`)
            .then((detail) => {
                if (cancelled) return;
                appliedItemQueryRef.current = `${page.url}:${requestedItemId}`;
                setInspectedItem(detail.item);
            })
            .catch(() => {
                // Deep links are conveniences only; ordinary queue truth remains authoritative if the row is unavailable.
            });
        return () => {
            cancelled = true;
        };
    }, [items, loading, page.url, requestedItemId, selectedItems, slug]);

    const visibleItems = useMemo(() => {
        if (selectedEnvelopeId === 'all') return items ?? [];
        if (selectedRowsLoading) return [];
        return (selectedItems ?? [])
            .filter((item) => item.envelope_id === selectedEnvelopeId)
            .sort((a, b) => a.row_index - b.row_index);
    }, [items, selectedItems, selectedEnvelopeId, selectedRowsLoading]);

    const stats = useMemo(() => {
        const rows = items ?? [];
        const uploads = envelopes ?? [];
        return {
            rows: rows.length,
            needsReview: rows.filter((row) => row.review_state === 'unreviewed' || row.review_state === 'needs_review')
                .length,
            quarantinedRows: rows.filter((row) => row.ingestion_state === 'quarantined').length,
            quarantinedUploads: uploads.filter((upload) => upload.ingestion_state === 'quarantined').length,
            normalizedUploads: uploads.filter((upload) => upload.ingestion_state === 'normalized').length,
            unassignedUploads: uploads.filter((upload) => !upload.financial_account_id).length,
        };
    }, [items, envelopes]);

    const handleUploaded = useCallback((envelopeId: string) => {
        setSelectedEnvelopeId(envelopeId);
    }, []);

    const handleQueueChanged = useCallback(() => {
        void load(false, selectedEnvelopeId);
    }, [load, selectedEnvelopeId]);

    const inspectedItemEnvelope = inspectedItem ? (envelopeById.get(inspectedItem.envelope_id) ?? null) : null;

    return (
        <AppLayout>
            <Head title="Review transactions" />
            <div className="mx-auto max-w-[1500px] px-4 py-5 sm:px-6 lg:px-8">
                <header className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
                    <div className="min-w-0">
                        <h1 className="text-xl font-bold tracking-tight text-slate-950 dark:text-white">
                            Review transactions
                        </h1>
                        <p className="mt-1 max-w-3xl text-sm leading-relaxed text-slate-600 dark:text-slate-400">
                            Durable staging with source provenance and explicit bank-import or reconciliation commit
                            handoff. Commit readiness is advisory; the server revalidates every row at commit time.
                        </p>
                    </div>
                    <button
                        type="button"
                        onClick={() => void load(false, selectedEnvelopeId)}
                        disabled={refreshing}
                        className="inline-flex min-h-10 shrink-0 cursor-pointer items-center justify-center gap-2 rounded-md border border-slate-300 bg-white px-3 py-2 text-sm font-semibold text-slate-700 hover:bg-slate-50 focus:ring-2 focus:ring-[#2a9d8f] focus:outline-none disabled:cursor-not-allowed disabled:opacity-55 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200 dark:hover:bg-slate-800"
                    >
                        <RefreshCw className={`h-4 w-4 ${refreshing ? 'animate-spin' : ''}`} />
                        Refresh
                    </button>
                </header>

                <div className="mt-4 grid grid-cols-2 divide-x divide-y overflow-hidden rounded-xl border border-slate-200 bg-white dark:divide-slate-800 dark:border-slate-800 dark:bg-slate-900 md:grid-cols-5 md:divide-y-0">
                    {[
                        { label: 'Rows in read window', value: stats.rows, icon: Rows3 },
                        { label: 'Rows awaiting review', value: stats.needsReview, icon: AlertTriangle },
                        { label: 'Normalized uploads', value: stats.normalizedUploads, icon: Files },
                        { label: 'Quarantined uploads', value: stats.quarantinedUploads, icon: ShieldAlert },
                        { label: 'Unassigned uploads', value: stats.unassignedUploads, icon: Inbox },
                    ].map((stat) => {
                        const Icon = stat.icon;
                        return (
                            <div key={stat.label} className="min-w-0 px-3 py-3">
                                <div className="flex items-center gap-1.5 text-[11px] font-medium text-slate-500 dark:text-slate-400">
                                    <Icon className="h-3.5 w-3.5 shrink-0" />
                                    <span className="truncate">{stat.label}</span>
                                </div>
                                <p className="mt-1 text-lg font-bold tabular-nums text-slate-950 dark:text-white">
                                    {stat.value}
                                </p>
                            </div>
                        );
                    })}
                </div>

                <div className="mt-4">
                    <ManualCsvUploadCard
                        slug={slug}
                        canUpload={canUpload}
                        financialAccounts={financialAccounts}
                        accountsError={accountsError}
                        onUploaded={handleUploaded}
                    />
                </div>

                {queueError && (
                    <div className="mt-4">
                        <ErrorPanel title="Review queue data could not be loaded" message={queueError} />
                    </div>
                )}

                <div className="mt-4 grid gap-4 lg:grid-cols-[300px_minmax(0,1fr)]">
                    <section
                        aria-labelledby="upload-list-title"
                        className="min-w-0 rounded-xl border border-slate-200 bg-white dark:border-slate-800 dark:bg-slate-900"
                    >
                        <div className="flex items-center justify-between border-b border-slate-200 px-3 py-2.5 dark:border-slate-800">
                            <h2
                                id="upload-list-title"
                                className="text-sm font-semibold text-slate-900 dark:text-slate-100"
                            >
                                Uploads
                            </h2>
                            <span className="text-xs text-slate-500 dark:text-slate-400">
                                {queueError ? '—' : (envelopes?.length ?? 0)}
                            </span>
                        </div>
                        {loading ? (
                            <div className="p-3">
                                <p role="status" className="sr-only">
                                    Loading uploads…
                                </p>
                                <SkeletonRows rows={4} />
                            </div>
                        ) : queueError ? (
                            <div className="px-4 py-8 text-center">
                                <AlertTriangle className="mx-auto h-8 w-8 text-rose-400 dark:text-rose-300" />
                                <p className="mt-2 text-sm font-semibold text-slate-900 dark:text-slate-100">
                                    Upload data unavailable
                                </p>
                                <p className="mt-1 text-xs leading-relaxed text-slate-500 dark:text-slate-400">
                                    The upload list could not be loaded, so this may not be empty. Use Refresh to try
                                    again.
                                </p>
                            </div>
                        ) : (envelopes ?? []).length === 0 ? (
                            <div className="px-4 py-8 text-center">
                                <FileText className="mx-auto h-8 w-8 text-slate-300 dark:text-slate-600" />
                                <p className="mt-2 text-sm font-semibold text-slate-900 dark:text-slate-100">
                                    No manual uploads yet
                                </p>
                                <p className="mt-1 text-xs leading-relaxed text-slate-500 dark:text-slate-400">
                                    Choose a CSV above to create the first durable review envelope.
                                </p>
                            </div>
                        ) : (
                            <div className="max-h-[520px] overflow-y-auto p-2">
                                <button
                                    type="button"
                                    onClick={() => setSelectedEnvelopeId('all')}
                                    className={`mb-1 flex w-full cursor-pointer items-center justify-between rounded-lg px-2.5 py-2 text-left text-sm font-semibold transition-colors focus:ring-2 focus:ring-[#2a9d8f] focus:outline-none ${
                                        selectedEnvelopeId === 'all'
                                            ? 'bg-emerald-50 text-[#1f7a6f] dark:bg-emerald-950/40 dark:text-emerald-200'
                                            : 'text-slate-700 hover:bg-slate-50 dark:text-slate-200 dark:hover:bg-slate-800/70'
                                    }`}
                                >
                                    <span>All rows</span>
                                    <span className="text-xs tabular-nums">{items?.length ?? 0}</span>
                                </button>
                                <ul className="space-y-1">
                                    {(envelopes ?? []).map((envelope) => {
                                        const active = selectedEnvelopeId === envelope.id;
                                        return (
                                            <li key={envelope.id}>
                                                <div
                                                    className={`flex rounded-lg border transition-colors ${
                                                        active
                                                            ? 'border-emerald-300 bg-emerald-50/70 dark:border-emerald-800 dark:bg-emerald-950/30'
                                                            : 'border-transparent hover:border-slate-200 hover:bg-slate-50 dark:hover:border-slate-800 dark:hover:bg-slate-800/60'
                                                    }`}
                                                >
                                                    <button
                                                        type="button"
                                                        onClick={() => setSelectedEnvelopeId(envelope.id)}
                                                        className="min-w-0 flex-1 cursor-pointer px-2.5 py-2 text-left focus:ring-2 focus:ring-[#2a9d8f] focus:outline-none"
                                                    >
                                                        <div className="flex min-w-0 items-center gap-2">
                                                            <p className="truncate text-sm font-semibold text-slate-900 dark:text-slate-100">
                                                                {envelope.filename ?? 'Manual CSV upload'}
                                                            </p>
                                                        </div>
                                                        <div className="mt-1 flex flex-wrap items-center gap-1">
                                                            <StateBadge
                                                                axis="ingestion"
                                                                value={envelope.ingestion_state}
                                                            />
                                                            {!envelope.financial_account_id && (
                                                                <span className="rounded-md border border-slate-200 bg-slate-50 px-1.5 py-0.5 text-[10px] font-semibold text-slate-600 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300">
                                                                    unassigned
                                                                </span>
                                                            )}
                                                        </div>
                                                        <p className="mt-1 text-[11px] text-slate-500 dark:text-slate-400">
                                                            {formatDateTime(envelope.created_at)} ·{' '}
                                                            {formatBytes(envelope.byte_size)}
                                                        </p>
                                                    </button>
                                                    <button
                                                        type="button"
                                                        onClick={() => setInspectedEnvelope(envelope)}
                                                        aria-label={`Inspect provenance for ${envelope.filename ?? envelope.id}`}
                                                        className="m-1 flex h-9 w-9 shrink-0 cursor-pointer items-center justify-center rounded-md text-slate-500 hover:bg-white hover:text-slate-800 focus:ring-2 focus:ring-[#2a9d8f] focus:outline-none dark:text-slate-400 dark:hover:bg-slate-900 dark:hover:text-slate-100"
                                                    >
                                                        <Info className="h-4 w-4" />
                                                    </button>
                                                </div>
                                            </li>
                                        );
                                    })}
                                </ul>
                            </div>
                        )}
                    </section>

                    <section
                        aria-labelledby="review-rows-title"
                        className="min-w-0 rounded-xl border border-slate-200 bg-white dark:border-slate-800 dark:bg-slate-900"
                    >
                        <div className="flex flex-col gap-2 border-b border-slate-200 px-3 py-2.5 sm:flex-row sm:items-center sm:justify-between dark:border-slate-800">
                            <div className="min-w-0">
                                <h2
                                    id="review-rows-title"
                                    className="truncate text-sm font-semibold text-slate-900 dark:text-slate-100"
                                >
                                    {selectedEnvelope
                                        ? (selectedEnvelope.filename ?? 'Selected upload')
                                        : 'All staged rows'}
                                </h2>
                                <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
                                    {selectedEnvelope
                                        ? visibleItems.length >= 500
                                            ? 'Showing the first 500 rows for this upload; additional rows may exist beyond this read window.'
                                            : 'Rows for this upload are fetched directly by envelope.'
                                        : 'Read window: up to 500 rows and 100 uploads returned by the current APIs.'}
                                </p>
                            </div>
                            {selectedEnvelope && (
                                <button
                                    type="button"
                                    onClick={() => setInspectedEnvelope(selectedEnvelope)}
                                    className="inline-flex min-h-9 shrink-0 cursor-pointer items-center justify-center gap-1.5 rounded-md border border-slate-300 px-2.5 py-1.5 text-xs font-semibold text-slate-700 hover:bg-slate-50 focus:ring-2 focus:ring-[#2a9d8f] focus:outline-none dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-800"
                                >
                                    <Info className="h-3.5 w-3.5" />
                                    Upload provenance
                                </button>
                            )}
                        </div>

                        {rowsLoading ? (
                            <div className="p-3">
                                <p role="status" className="sr-only">
                                    Loading staged rows…
                                </p>
                                <SkeletonRows rows={7} />
                            </div>
                        ) : queueError ? (
                            <div className="px-4 py-12 text-center">
                                <AlertTriangle className="mx-auto h-9 w-9 text-rose-400 dark:text-rose-300" />
                                <p className="mt-2 text-sm font-semibold text-slate-900 dark:text-slate-100">
                                    Staged rows unavailable
                                </p>
                                <p className="mx-auto mt-1 max-w-md text-xs leading-relaxed text-slate-500 dark:text-slate-400">
                                    The row list could not be loaded, so this may not be empty. Use Refresh to try
                                    again.
                                </p>
                            </div>
                        ) : visibleItems.length === 0 ? (
                            <div className="px-4 py-12 text-center">
                                <Inbox className="mx-auto h-9 w-9 text-slate-300 dark:text-slate-600" />
                                <p className="mt-2 text-sm font-semibold text-slate-900 dark:text-slate-100">
                                    {selectedEnvelope ? 'No rows are available for this upload' : 'No staged rows yet'}
                                </p>
                                <p className="mx-auto mt-1 max-w-md text-xs leading-relaxed text-slate-500 dark:text-slate-400">
                                    {selectedEnvelope?.ingestion_state === 'quarantined'
                                        ? 'This upload was quarantined before rows were materialized. Inspect upload provenance for validation errors.'
                                        : 'Upload a manual CSV to stage rows for review. Rows stay staged here until explicit review and commit workflows complete.'}
                                </p>
                                {selectedEnvelope && (
                                    <button
                                        type="button"
                                        onClick={() => setInspectedEnvelope(selectedEnvelope)}
                                        className="mt-4 inline-flex min-h-10 cursor-pointer items-center justify-center gap-2 rounded-md border border-slate-300 px-3 py-2 text-sm font-semibold text-slate-700 hover:bg-slate-50 focus:ring-2 focus:ring-[#2a9d8f] focus:outline-none dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-800"
                                    >
                                        <Info className="h-4 w-4" />
                                        Inspect upload provenance
                                    </button>
                                )}
                            </div>
                        ) : (
                            <>
                                <div className="hidden overflow-x-auto lg:block">
                                    <table className="min-w-full divide-y divide-slate-200 text-sm dark:divide-slate-800">
                                        <thead className="bg-slate-50 dark:bg-slate-950/70">
                                            <tr>
                                                <th
                                                    scope="col"
                                                    className="px-2 py-2 text-left text-[11px] font-semibold text-slate-500 uppercase dark:text-slate-400"
                                                >
                                                    Date
                                                </th>
                                                <th
                                                    scope="col"
                                                    className="px-2 py-2 text-left text-[11px] font-semibold text-slate-500 uppercase dark:text-slate-400"
                                                >
                                                    Description
                                                </th>
                                                <th
                                                    scope="col"
                                                    className="px-2 py-2 text-right text-[11px] font-semibold text-slate-500 uppercase dark:text-slate-400"
                                                >
                                                    Amount
                                                </th>
                                                <th
                                                    scope="col"
                                                    className="px-2 py-2 text-left text-[11px] font-semibold text-slate-500 uppercase dark:text-slate-400"
                                                >
                                                    Lifecycle axes
                                                </th>
                                                <th
                                                    scope="col"
                                                    className="hidden px-2 py-2 text-left text-[11px] font-semibold text-slate-500 uppercase 2xl:table-cell dark:text-slate-400"
                                                >
                                                    Source
                                                </th>
                                                <th
                                                    scope="col"
                                                    className="px-2 py-2 text-right text-[11px] font-semibold text-slate-500 uppercase dark:text-slate-400"
                                                >
                                                    Detail
                                                </th>
                                            </tr>
                                        </thead>
                                        <tbody className="divide-y divide-slate-100 dark:divide-slate-800/80">
                                            {visibleItems.map((item) => {
                                                const envelope = envelopeById.get(item.envelope_id);
                                                const isOutflow = item.direction === 'outflow';
                                                const DirectionIcon = isOutflow ? ArrowUpRight : ArrowDownLeft;
                                                return (
                                                    <tr
                                                        key={item.id}
                                                        className="align-top transition-colors hover:bg-slate-50/80 dark:hover:bg-slate-800/40"
                                                    >
                                                        <td className="px-2 py-2.5 whitespace-nowrap text-slate-700 dark:text-slate-300">
                                                            {item.transaction_date}
                                                        </td>
                                                        <td className="max-w-[360px] px-2 py-2.5">
                                                            <div className="flex min-w-0 items-start gap-2">
                                                                <DirectionIcon
                                                                    className={`mt-0.5 h-4 w-4 shrink-0 ${isOutflow ? 'text-rose-600 dark:text-rose-300' : 'text-emerald-600 dark:text-emerald-300'}`}
                                                                />
                                                                <div className="min-w-0">
                                                                    <p className="wrap-anywhere font-medium text-slate-900 dark:text-slate-100">
                                                                        {item.description}
                                                                    </p>
                                                                    <p className="mt-0.5 truncate text-xs text-slate-500 dark:text-slate-400">
                                                                        {item.payee_name ??
                                                                            item.reference ??
                                                                            item.description_normalized}
                                                                    </p>
                                                                </div>
                                                            </div>
                                                        </td>
                                                        <td
                                                            className={`px-2 py-2.5 text-right font-semibold whitespace-nowrap tabular-nums ${
                                                                isOutflow
                                                                    ? 'text-rose-700 dark:text-rose-300'
                                                                    : 'text-emerald-700 dark:text-emerald-300'
                                                            }`}
                                                        >
                                                            {formatMoney(item.amount, item.currency_code, {
                                                                showCode: true,
                                                            })}
                                                        </td>
                                                        <td className="px-2 py-2.5">
                                                            <div className="flex max-w-[290px] flex-wrap gap-1">
                                                                <StateBadge
                                                                    axis="ingestion"
                                                                    value={item.ingestion_state}
                                                                />
                                                                <StateBadge axis="review" value={item.review_state} />
                                                                <StateBadge axis="commit" value={item.commit_state} />
                                                            </div>
                                                            <ExtractionRowBadges item={item} />
                                                        </td>
                                                        <td className="hidden max-w-[170px] px-2 py-2.5 text-xs text-slate-500 2xl:table-cell dark:text-slate-400">
                                                            <p className="truncate">
                                                                {envelope?.filename ?? 'Upload unavailable'}
                                                            </p>
                                                            <p className="mt-0.5">row index {item.row_index}</p>
                                                        </td>
                                                        <td className="px-2 py-2.5 text-right">
                                                            <button
                                                                type="button"
                                                                onClick={() => setInspectedItem(item)}
                                                                aria-label={`Inspect row ${item.row_index}: ${item.description}`}
                                                                className="inline-flex min-h-9 cursor-pointer items-center justify-center rounded-md border border-slate-300 px-2.5 py-1.5 text-xs font-semibold text-slate-700 hover:bg-slate-100 focus:ring-2 focus:ring-[#2a9d8f] focus:outline-none dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-800"
                                                            >
                                                                Inspect
                                                            </button>
                                                        </td>
                                                    </tr>
                                                );
                                            })}
                                        </tbody>
                                    </table>
                                </div>

                                <ul className="divide-y divide-slate-100 lg:hidden dark:divide-slate-800">
                                    {visibleItems.map((item) => {
                                        const envelope = envelopeById.get(item.envelope_id);
                                        const isOutflow = item.direction === 'outflow';
                                        const DirectionIcon = isOutflow ? ArrowUpRight : ArrowDownLeft;
                                        return (
                                            <li key={item.id} className="px-3 py-3">
                                                <div className="flex items-start gap-3">
                                                    <DirectionIcon
                                                        className={`mt-1 h-4 w-4 shrink-0 ${isOutflow ? 'text-rose-600 dark:text-rose-300' : 'text-emerald-600 dark:text-emerald-300'}`}
                                                    />
                                                    <div className="min-w-0 flex-1">
                                                        <div className="flex items-start justify-between gap-3">
                                                            <div className="min-w-0">
                                                                <p className="wrap-anywhere text-sm font-semibold text-slate-900 dark:text-slate-100">
                                                                    {item.description}
                                                                </p>
                                                                <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
                                                                    {item.transaction_date} · row index {item.row_index}
                                                                </p>
                                                            </div>
                                                            <p
                                                                className={`shrink-0 text-sm font-bold whitespace-nowrap tabular-nums ${
                                                                    isOutflow
                                                                        ? 'text-rose-700 dark:text-rose-300'
                                                                        : 'text-emerald-700 dark:text-emerald-300'
                                                                }`}
                                                            >
                                                                {formatMoney(item.amount, item.currency_code, {
                                                                    showCode: true,
                                                                })}
                                                            </p>
                                                        </div>
                                                        <div className="mt-2 flex flex-wrap gap-1">
                                                            <StateBadge axis="ingestion" value={item.ingestion_state} />
                                                            <StateBadge axis="review" value={item.review_state} />
                                                            <StateBadge axis="commit" value={item.commit_state} />
                                                        </div>
                                                        <ExtractionRowBadges item={item} />
                                                        <div className="mt-3 flex items-center justify-between gap-2">
                                                            <p className="min-w-0 truncate text-xs text-slate-500 dark:text-slate-400">
                                                                {envelope?.filename ?? <EmptyValue />}
                                                            </p>
                                                            <button
                                                                type="button"
                                                                onClick={() => setInspectedItem(item)}
                                                                aria-label={`Inspect row ${item.row_index}: ${item.description}`}
                                                                className="inline-flex min-h-10 shrink-0 cursor-pointer items-center justify-center rounded-md border border-slate-300 px-3 py-2 text-xs font-semibold text-slate-700 hover:bg-slate-100 focus:ring-2 focus:ring-[#2a9d8f] focus:outline-none dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-800"
                                                            >
                                                                Inspect
                                                            </button>
                                                        </div>
                                                    </div>
                                                </div>
                                            </li>
                                        );
                                    })}
                                </ul>
                            </>
                        )}
                    </section>
                </div>
            </div>

            <EnvelopeInspector slug={slug} envelope={inspectedEnvelope} onClose={() => setInspectedEnvelope(null)} />
            <ItemInspector
                slug={slug}
                item={inspectedItem}
                envelope={inspectedItemEnvelope}
                accounts={ledgerAccounts}
                financialAccounts={financialAccounts}
                compatibility={compatibility}
                compatibilityError={compatibilityError}
                accountsError={ledgerAccountsError}
                workspaceRole={workspace?.role}
                onQueueChanged={handleQueueChanged}
                onClose={() => setInspectedItem(null)}
            />
        </AppLayout>
    );
}
