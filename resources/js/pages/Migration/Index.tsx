import { Head, usePage } from '@inertiajs/react';
import {
    AlertTriangle,
    CheckCircle2,
    ChevronDown,
    ChevronRight,
    FileArchive,
    FileUp,
    Info,
    Loader2,
    LockKeyhole,
    RefreshCw,
    ShieldCheck,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
    collisionCandidates,
    collisionSummaryText,
    decisionPreview,
    mappingCounts,
    mappingExceptionReasons,
    mappingProposalSummary,
    mappingStatusLabel,
    migrationSubjectLabel,
    requiresBirEvidence,
    requiresCurrencyEvidence,
    scalarEntries,
    signoffOptions,
    terminalDecisionBadgeLabel,
    terminalDecisionSummary,
    terminalDecisionType,
    type MigrationDecisionType,
    type MigrationMapping,
} from '@/components/migration/migrationMapping';
import { inputClass, labelClass } from '@/components/transactions/constants';
import { Modal } from '@/components/ui/Modal';
import { useToast } from '@/components/ui/Toast';
import { AppLayout } from '@/layouts/AppLayout';
import { getJsonHeaders } from '@/lib/csrf';
import { workspacePath, type SharedProps } from '@/types/books';

interface MigrationPageProps extends SharedProps {
    can_manage_migration?: boolean;
}

interface MigrationBatchSummary {
    id: string;
    root_batch_id: string;
    batch_kind: string;
    status: string;
    migration_mode: string;
    cutoff_date: string;
    functional_currency: string;
    timezone: string;
    source_snapshot_sha256: string | null;
    object_count: number;
    created_at: string;
    updated_at: string;
}

interface MigrationBatchDetail {
    batch: Omit<MigrationBatchSummary, 'object_count'> & {
        source_system: string;
        import_lane: string;
        source_product_region: string | null;
        batch_config_sha256: string;
        idempotency_key: string;
    };
    artifact: {
        id: string;
        artifact_kind: string;
        filename: string | null;
        content_type: string | null;
        byte_size: number | null;
        payload_sha256: string;
        parser_version: string;
        metadata: Record<string, any>;
        created_at: string;
    } | null;
    operation: {
        id: string;
        operation_key: string;
        operation_type: string;
        status: string;
        attempt_count: number;
        failure_reason: string | null;
        request_sha256: string;
        result_sha256: string | null;
    } | null;
    workspace_authority: {
        current_authoritative_system: string;
        migration_interaction_mode: string;
        parallel_run_write_policy: string | null;
        comparison_epoch: number;
    } | null;
    inventory: {
        object_count: number;
        quarantined_count: number;
        skipped_non_goal_count: number;
        by_type: Array<{
            source_object_type: string;
            object_count: number;
            quarantined_count: number;
            skipped_non_goal_count: number;
            present_count: number;
            not_present_count: number;
        }>;
        objects: Array<{
            id: string;
            object_identity_id: string;
            source_object_type: string;
            source_object_id: string | null;
            presence_state: string;
            disposition: string;
            exception_reason_code: string | null;
            payload_sha256: string;
            summary: {
                source: Record<string, any> | null;
                fields: Record<string, any>;
            };
        }>;
        preview_limit: number;
    };
}

interface MappingListResponse {
    batch_id: string;
    root_batch_id: string;
    mappings: MigrationMapping[];
    pagination: { limit: number; offset: number; total_count: number };
    review_version: string;
}

const statusClasses: Record<string, string> = {
    proposed: 'border-sky-200 bg-sky-50 text-sky-800 dark:border-sky-900 dark:bg-sky-950/40 dark:text-sky-200',
    needs_review:
        'border-amber-200 bg-amber-50 text-amber-900 dark:border-amber-900 dark:bg-amber-950/40 dark:text-amber-200',
    approved:
        'border-emerald-200 bg-emerald-50 text-emerald-800 dark:border-emerald-900 dark:bg-emerald-950/40 dark:text-emerald-200',
    rejected:
        'border-slate-300 bg-slate-100 text-slate-700 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200',
    stale_requires_reapproval:
        'border-orange-200 bg-orange-50 text-orange-900 dark:border-orange-900 dark:bg-orange-950/40 dark:text-orange-200',
};

const buttonPrimary =
    'inline-flex min-h-11 items-center justify-center gap-2 rounded-lg bg-teal-700 px-4 py-2 text-sm font-semibold text-white shadow-sm transition hover:bg-teal-800 focus:outline-none focus:ring-2 focus:ring-teal-500 focus:ring-offset-2 disabled:cursor-not-allowed disabled:opacity-50 dark:focus:ring-offset-slate-950';
const buttonSecondary =
    'inline-flex min-h-11 items-center justify-center gap-2 rounded-lg border border-slate-300 bg-white px-4 py-2 text-sm font-semibold text-slate-700 transition hover:bg-slate-50 focus:outline-none focus:ring-2 focus:ring-teal-500 focus:ring-offset-2 disabled:cursor-not-allowed disabled:opacity-50 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200 dark:hover:bg-slate-800 dark:focus:ring-offset-slate-950';

function cx(...classes: Array<string | false | null | undefined>) {
    return classes.filter(Boolean).join(' ');
}

function formatBytes(bytes: number | null | undefined) {
    if (bytes == null) return 'Unknown size';
    if (bytes < 1024) return `${bytes} B`;
    if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
    return `${(bytes / (1024 * 1024)).toFixed(2)} MiB`;
}

function titleize(value: string | null | undefined) {
    if (!value) return 'Unknown';
    return value.replaceAll('_', ' ').replace(/\b\w/g, (char) => char.toUpperCase());
}

function hashText(hash: string | null | undefined) {
    if (!hash) return 'Unavailable';
    return hash;
}

async function parseError(response: Response, fallback: string): Promise<string> {
    try {
        const body = await response.json();
        if (typeof body?.message === 'string') return body.message;
    } catch {
        // Fall through to bounded HTTP evidence.
    }
    return `${fallback} (HTTP ${response.status})`;
}

async function fileToBase64(file: File): Promise<string> {
    const bytes = new Uint8Array(await file.arrayBuffer());
    const chunkSize = 0x8000;
    let binary = '';
    for (let index = 0; index < bytes.length; index += chunkSize) {
        binary += String.fromCharCode(...bytes.subarray(index, index + chunkSize));
    }
    return btoa(binary);
}

function EvidenceTable({ value, caption }: { value: unknown; caption: string }) {
    const entries = scalarEntries(value);
    if (entries.length === 0) {
        return <p className="text-xs text-slate-500 dark:text-slate-400">No scalar evidence fields available.</p>;
    }
    return (
        <table className="w-full border-collapse text-left text-xs" aria-label={caption}>
            <caption className="sr-only">{caption}</caption>
            <tbody>
                {entries.map(([key, item]) => (
                    <tr key={key} className="border-b border-slate-100 last:border-0 dark:border-slate-800">
                        <th scope="row" className="w-2/5 py-1.5 pr-3 font-medium text-slate-500 dark:text-slate-400">
                            {key}
                        </th>
                        <td className="break-words py-1.5 text-slate-800 dark:text-slate-200">{item}</td>
                    </tr>
                ))}
            </tbody>
        </table>
    );
}

function StatusBadge({ status }: { status: string }) {
    return (
        <span
            className={cx(
                'inline-flex rounded-full border px-2 py-0.5 text-[11px] font-semibold whitespace-nowrap',
                statusClasses[status] ?? statusClasses.rejected,
            )}
        >
            {mappingStatusLabel(status)}
        </span>
    );
}

export default function MigrationIndex({ can_manage_migration = false }: MigrationPageProps) {
    const { workspace } = usePage<SharedProps>().props;
    const { showToast } = useToast();
    const slug = workspace?.slug ?? '';
    const role = workspace?.role ?? null;

    const [batches, setBatches] = useState<MigrationBatchSummary[]>([]);
    const [batchesLoading, setBatchesLoading] = useState(true);
    const [selectedBatchId, setSelectedBatchId] = useState<string | null>(() => {
        if (typeof window === 'undefined') return null;
        return new URLSearchParams(window.location.search).get('batch');
    });
    const [detail, setDetail] = useState<MigrationBatchDetail | null>(null);
    const [detailLoading, setDetailLoading] = useState(false);
    const [detailError, setDetailError] = useState<string | null>(null);
    const [mappings, setMappings] = useState<MigrationMapping[]>([]);
    const [mappingsMeta, setMappingsMeta] = useState<MappingListResponse['pagination'] | null>(null);
    const [mappingsLoading, setMappingsLoading] = useState(false);
    const [mappingsError, setMappingsError] = useState<string | null>(null);
    const [mappingOffset, setMappingOffset] = useState(0);

    const [selectedFile, setSelectedFile] = useState<File | null>(null);
    const [migrationMode, setMigrationMode] = useState('full_history');
    const [cutoffDate, setCutoffDate] = useState('');
    const [sourceRegion, setSourceRegion] = useState('');
    const [importing, setImporting] = useState(false);
    const [importError, setImportError] = useState<string | null>(null);
    const [generating, setGenerating] = useState(false);
    const [generationMessage, setGenerationMessage] = useState<string | null>(null);
    const [expandedRows, setExpandedRows] = useState<Set<string>>(new Set());
    const [signoffMapping, setSignoffMapping] = useState<MigrationMapping | null>(null);

    const loadBatches = useCallback(async () => {
        if (!slug) return;
        setBatchesLoading(true);
        try {
            const response = await fetch(workspacePath(slug, '/migration/batches'), {
                credentials: 'same-origin',
                headers: getJsonHeaders(),
            });
            if (!response.ok) throw new Error(await parseError(response, 'Could not load migration batches'));
            const body = (await response.json()) as { batches: MigrationBatchSummary[] };
            setBatches(body.batches ?? []);
        } catch (error) {
            showToast(error instanceof Error ? error.message : 'Could not load migration batches', { icon: 'error' });
        } finally {
            setBatchesLoading(false);
        }
    }, [showToast, slug]);

    const loadBatchDetail = useCallback(
        async (batchId: string) => {
            if (!slug) return;
            setDetailLoading(true);
            setDetailError(null);
            try {
                const response = await fetch(workspacePath(slug, `/migration/batches/${batchId}`), {
                    credentials: 'same-origin',
                    headers: getJsonHeaders(),
                });
                if (!response.ok)
                    throw new Error(await parseError(response, 'Could not load migration batch inventory'));
                setDetail((await response.json()) as MigrationBatchDetail);
            } catch (error) {
                setDetail(null);
                setDetailError(error instanceof Error ? error.message : 'Could not load migration batch inventory');
            } finally {
                setDetailLoading(false);
            }
        },
        [slug],
    );

    const loadMappings = useCallback(
        async (batchId: string, offset = mappingOffset) => {
            if (!slug) return;
            setMappingsLoading(true);
            setMappingsError(null);
            try {
                const response = await fetch(
                    workspacePath(slug, `/migration/batches/${batchId}/mappings?limit=200&offset=${offset}`),
                    { credentials: 'same-origin', headers: getJsonHeaders() },
                );
                if (!response.ok) throw new Error(await parseError(response, 'Could not load migration mappings'));
                const body = (await response.json()) as MappingListResponse;
                setMappings(body.mappings ?? []);
                setMappingsMeta(body.pagination);
            } catch (error) {
                setMappings([]);
                setMappingsMeta(null);
                setMappingsError(error instanceof Error ? error.message : 'Could not load migration mappings');
            } finally {
                setMappingsLoading(false);
            }
        },
        [mappingOffset, slug],
    );

    useEffect(() => {
        void loadBatches();
    }, [loadBatches]);

    useEffect(() => {
        if (!selectedBatchId) return;
        void loadBatchDetail(selectedBatchId);
        void loadMappings(selectedBatchId, mappingOffset);
    }, [selectedBatchId, mappingOffset, loadBatchDetail, loadMappings]);

    const selectBatch = (batchId: string) => {
        setSelectedBatchId(batchId);
        setMappingOffset(0);
        if (typeof window !== 'undefined') {
            const url = new URL(window.location.href);
            url.searchParams.set('batch', batchId);
            window.history.replaceState(null, '', `${url.pathname}${url.search}`);
        }
    };

    const handleImport = async (event: React.FormEvent) => {
        event.preventDefault();
        if (!selectedFile || !slug || !can_manage_migration) return;
        setImporting(true);
        setImportError(null);
        try {
            if (!/\.(zip|csv|xlsx)$/i.test(selectedFile.name)) {
                throw new Error('Unsupported file type. Use a QuickBooks ZIP, CSV, or XLSX export.');
            }
            const contentBase64 = await fileToBase64(selectedFile);
            const response = await fetch(workspacePath(slug, '/migration/imports'), {
                method: 'POST',
                credentials: 'same-origin',
                headers: getJsonHeaders(),
                body: JSON.stringify({
                    filename: selectedFile.name,
                    content_type: selectedFile.type || null,
                    content_base64: contentBase64,
                    idempotency_key: crypto.randomUUID(),
                    migration_mode: migrationMode,
                    cutoff_date: cutoffDate,
                    source_product_region: sourceRegion.trim() || null,
                }),
            });
            if (!response.ok) throw new Error(await parseError(response, 'Migration import failed'));
            const body = await response.json();
            const importedBatchId = body?.import?.batch_id as string | undefined;
            if (!importedBatchId) throw new Error('Migration import response did not include a batch id');
            showToast(
                body?.import?.idempotent_replay
                    ? 'Exact migration import replay loaded; no duplicate batch was created'
                    : 'Migration snapshot imported into isolated review evidence',
                { icon: 'success' },
            );
            setSelectedFile(null);
            selectBatch(importedBatchId);
            await Promise.all([loadBatches(), loadBatchDetail(importedBatchId)]);
        } catch (error) {
            setImportError(error instanceof Error ? error.message : 'Migration import failed');
        } finally {
            setImporting(false);
        }
    };

    const generateMappings = async () => {
        if (!selectedBatchId || !can_manage_migration) return;
        setGenerating(true);
        setGenerationMessage(null);
        try {
            const response = await fetch(
                workspacePath(slug, `/migration/batches/${selectedBatchId}/mapping-proposals`),
                {
                    method: 'POST',
                    credentials: 'same-origin',
                    headers: getJsonHeaders(),
                    body: JSON.stringify({}),
                },
            );
            if (!response.ok) throw new Error(await parseError(response, 'Could not generate mapping proposals'));
            const body = await response.json();
            const generation = body?.generation;
            setGenerationMessage(
                generation?.idempotent_replay
                    ? `Exact replay: ${generation.mapping_count} existing mapping proposal(s), no duplicate generation.`
                    : `Generated ${generation?.created_count ?? 0} new mapping proposal(s). These are proposals, not decisions.`,
            );
            await loadMappings(selectedBatchId, 0);
            setMappingOffset(0);
        } catch (error) {
            showToast(error instanceof Error ? error.message : 'Could not generate mapping proposals', {
                icon: 'error',
            });
        } finally {
            setGenerating(false);
        }
    };

    const counts = useMemo(() => mappingCounts(mappings), [mappings]);
    const totalPages = mappingsMeta ? Math.max(1, Math.ceil(mappingsMeta.total_count / mappingsMeta.limit)) : 1;
    const currentPage = mappingsMeta ? Math.floor(mappingsMeta.offset / mappingsMeta.limit) + 1 : 1;

    return (
        <AppLayout>
            <Head title="QuickBooks Migration" />
            <div className="mx-auto w-full max-w-7xl px-4 py-5 sm:px-6 lg:px-8">
                <header className="mb-6 flex flex-col gap-4 lg:flex-row lg:items-start lg:justify-between">
                    <div className="max-w-3xl">
                        <div className="flex flex-wrap items-center gap-3">
                            <h1 className="text-2xl font-bold tracking-tight text-slate-950 dark:text-slate-50">
                                QuickBooks migration
                            </h1>
                            <span className="inline-flex items-center gap-2 rounded-full border border-teal-200 bg-teal-50 px-3 py-1 text-xs font-semibold text-teal-800 dark:border-teal-900 dark:bg-teal-950/40 dark:text-teal-200">
                                <ShieldCheck className="h-3.5 w-3.5" /> Controlled onboarding
                            </span>
                        </div>
                        <p className="mt-2 text-sm leading-6 text-slate-600 dark:text-slate-300">
                            Import a file export into isolated migration evidence, inspect the source inventory, and
                            sign off mappings one at a time. Mapping proposals are not decisions. This screen never
                            writes journals, ledger rows, or reference data; signoff only records immutable mapping
                            evidence for later lanes.
                        </p>
                    </div>
                    <div className="rounded-xl border border-amber-200 bg-amber-50 p-3 text-sm text-amber-950 dark:border-amber-900 dark:bg-amber-950/30 dark:text-amber-100 lg:max-w-sm">
                        <div className="flex gap-2">
                            <LockKeyhole className="mt-0.5 h-4 w-4 shrink-0" />
                            <p>
                                v1 accepts empty/new workspaces only. QuickBooks is treated as authoritative during
                                migration; migrated operational scope remains hard read-only in later parallel-run
                                phases.
                            </p>
                        </div>
                    </div>
                </header>

                {!can_manage_migration && (
                    <div className="mb-5 rounded-xl border border-sky-200 bg-sky-50 p-4 text-sm text-sky-900 dark:border-sky-900 dark:bg-sky-950/30 dark:text-sky-100">
                        You can review migration evidence, but only owner, admin, or accountant members can create
                        batches or sign off mappings. Tax/BIR and currency decisions additionally require owner or
                        accountant authority.
                    </div>
                )}

                <div className="grid gap-5 xl:grid-cols-[minmax(0,24rem)_minmax(0,1fr)]">
                    <div className="space-y-5">
                        <section className="rounded-2xl border border-slate-200 bg-white p-4 shadow-sm dark:border-slate-800 dark:bg-slate-900">
                            <div className="mb-4 flex items-start gap-3">
                                <div className="rounded-xl bg-teal-100 p-2 text-teal-800 dark:bg-teal-950 dark:text-teal-200">
                                    <FileUp className="h-5 w-5" />
                                </div>
                                <div>
                                    <h2 className="text-base font-semibold text-slate-950 dark:text-slate-50">
                                        Create migration batch
                                    </h2>
                                    <p className="mt-1 text-xs leading-5 text-slate-500 dark:text-slate-400">
                                        Upload one bounded QuickBooks file export. Import creates immutable source
                                        evidence and starts no ledger effect.
                                    </p>
                                </div>
                            </div>
                            <form onSubmit={handleImport} className="space-y-4">
                                <div>
                                    <label htmlFor="migration-file" className={labelClass}>
                                        QuickBooks export file
                                    </label>
                                    <input
                                        id="migration-file"
                                        type="file"
                                        accept=".zip,.csv,.xlsx,application/zip,text/csv,application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
                                        disabled={!can_manage_migration || importing}
                                        onChange={(event) => setSelectedFile(event.currentTarget.files?.[0] ?? null)}
                                        className="block w-full rounded-lg border border-slate-300 bg-white px-3 py-2 text-sm text-slate-700 file:mr-3 file:rounded-md file:border-0 file:bg-teal-50 file:px-3 file:py-2 file:text-sm file:font-semibold file:text-teal-800 hover:file:bg-teal-100 disabled:cursor-not-allowed disabled:opacity-60 dark:border-slate-700 dark:bg-slate-950 dark:text-teal-100 dark:file:bg-teal-950 dark:file:text-teal-100"
                                    />
                                    <p className="mt-1 text-xs text-slate-500 dark:text-slate-400">
                                        Accepted: ZIP, CSV, or XLSX. Large uploads are bounded by the backend import
                                        contract.
                                    </p>
                                </div>
                                <div>
                                    <label htmlFor="migration-mode" className={labelClass}>
                                        Declared history mode
                                    </label>
                                    <select
                                        id="migration-mode"
                                        value={migrationMode}
                                        onChange={(event) => setMigrationMode(event.target.value)}
                                        className={inputClass}
                                        disabled={!can_manage_migration || importing}
                                    >
                                        <option value="full_history">Full journal history</option>
                                        <option value="opening_balance_plus_archive">
                                            Opening balances plus archived detail
                                        </option>
                                        <option value="opening_balance_only">Opening balances only</option>
                                    </select>
                                    <p className="mt-1 text-xs text-slate-500 dark:text-slate-400">
                                        This declaration is stored as batch evidence for later validation. It does not
                                        import or write journal history in this PR23 surface.
                                    </p>
                                </div>
                                <div>
                                    <label htmlFor="cutoff-date" className={labelClass}>
                                        Migration cutoff date
                                    </label>
                                    <input
                                        id="cutoff-date"
                                        type="date"
                                        required
                                        value={cutoffDate}
                                        onChange={(event) => setCutoffDate(event.target.value)}
                                        className={inputClass}
                                        disabled={!can_manage_migration || importing}
                                    />
                                </div>
                                <div>
                                    <label htmlFor="source-region" className={labelClass}>
                                        QuickBooks product region{' '}
                                        <span className="font-normal text-slate-400">optional</span>
                                    </label>
                                    <input
                                        id="source-region"
                                        type="text"
                                        value={sourceRegion}
                                        onChange={(event) => setSourceRegion(event.target.value)}
                                        placeholder="For example: PH, US, global"
                                        maxLength={64}
                                        className={inputClass}
                                        disabled={!can_manage_migration || importing}
                                    />
                                </div>
                                {importError && (
                                    <div
                                        role="alert"
                                        className="rounded-lg border border-red-200 bg-red-50 p-3 text-sm text-red-800 dark:border-red-900 dark:bg-red-950/40 dark:text-red-200"
                                    >
                                        {importError}
                                    </div>
                                )}
                                <button
                                    type="submit"
                                    className={buttonPrimary}
                                    disabled={!can_manage_migration || importing || !selectedFile || !cutoffDate}
                                >
                                    {importing && <Loader2 className="h-4 w-4 animate-spin" />}
                                    {importing ? 'Importing source evidence…' : 'Import migration snapshot'}
                                </button>
                            </form>
                        </section>

                        <section className="rounded-2xl border border-slate-200 bg-white p-4 shadow-sm dark:border-slate-800 dark:bg-slate-900">
                            <div className="mb-3 flex items-center justify-between gap-3">
                                <h2 className="text-base font-semibold text-slate-950 dark:text-slate-50">
                                    Migration batches
                                </h2>
                                <button
                                    type="button"
                                    className={buttonSecondary}
                                    onClick={() => void loadBatches()}
                                    disabled={batchesLoading}
                                >
                                    <RefreshCw className={cx('h-4 w-4', batchesLoading && 'animate-spin')} />
                                    Refresh
                                </button>
                            </div>
                            {batchesLoading ? (
                                <p className="text-sm text-slate-500 dark:text-slate-400">Loading migration batches…</p>
                            ) : batches.length === 0 ? (
                                <div className="rounded-xl border border-dashed border-slate-300 p-4 text-sm text-slate-500 dark:border-slate-700 dark:text-slate-400">
                                    No migration batches yet. Import a QuickBooks file export to create isolated source
                                    evidence.
                                </div>
                            ) : (
                                <ul className="space-y-2" aria-label="Recent migration batches">
                                    {batches.map((batch) => (
                                        <li key={batch.id}>
                                            <button
                                                type="button"
                                                onClick={() => selectBatch(batch.id)}
                                                className={cx(
                                                    'w-full rounded-xl border p-3 text-left transition focus:outline-none focus:ring-2 focus:ring-teal-500',
                                                    selectedBatchId === batch.id
                                                        ? 'border-teal-500 bg-teal-50 dark:bg-teal-950/30'
                                                        : 'border-slate-200 bg-white hover:bg-slate-50 dark:border-slate-800 dark:bg-slate-900 dark:hover:bg-slate-800',
                                                )}
                                            >
                                                <div className="flex items-center justify-between gap-3">
                                                    <span className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                                                        {titleize(batch.migration_mode)}
                                                    </span>
                                                    <StatusBadge status={batch.status} />
                                                </div>
                                                <div className="mt-1 text-xs text-slate-500 dark:text-slate-400">
                                                    Cutoff {batch.cutoff_date} · {batch.object_count} source object(s)
                                                </div>
                                            </button>
                                        </li>
                                    ))}
                                </ul>
                            )}
                        </section>
                    </div>

                    <div className="min-w-0 space-y-5">
                        {!selectedBatchId ? (
                            <section className="rounded-2xl border border-dashed border-slate-300 bg-white p-8 text-center shadow-sm dark:border-slate-700 dark:bg-slate-900">
                                <FileArchive className="mx-auto h-10 w-10 text-slate-300 dark:text-slate-600" />
                                <h2 className="mt-3 text-lg font-semibold text-slate-900 dark:text-slate-100">
                                    Select or create a batch
                                </h2>
                                <p className="mx-auto mt-2 max-w-xl text-sm text-slate-500 dark:text-slate-400">
                                    Source inventory, mapping proposals, exception explanations, and signoff evidence
                                    appear here after a migration batch is selected.
                                </p>
                            </section>
                        ) : (
                            <>
                                <BatchInventoryPanel
                                    detail={detail}
                                    loading={detailLoading}
                                    error={detailError}
                                    onGenerate={generateMappings}
                                    generating={generating}
                                    canManage={can_manage_migration}
                                    generationMessage={generationMessage}
                                />
                                <section className="rounded-2xl border border-slate-200 bg-white shadow-sm dark:border-slate-800 dark:bg-slate-900">
                                    <div className="border-b border-slate-200 p-4 dark:border-slate-800">
                                        <div className="flex flex-col gap-3 lg:flex-row lg:items-start lg:justify-between">
                                            <div>
                                                <h2 className="text-base font-semibold text-slate-950 dark:text-slate-50">
                                                    Mapping review
                                                </h2>
                                                <p className="mt-1 max-w-3xl text-sm leading-6 text-slate-600 dark:text-slate-300">
                                                    Every row starts as a proposal, not a decision. Signoff is explicit
                                                    per mapping and requires exact source/version evidence. Approved
                                                    mappings do not create or reuse targets until a later reference-data
                                                    application lane.
                                                </p>
                                            </div>
                                            <div className="flex flex-wrap gap-2" aria-label="Mapping status summary">
                                                {Object.entries(counts).map(([status, count]) => (
                                                    <span
                                                        key={status}
                                                        className={cx(
                                                            'rounded-full border px-2 py-1 text-xs font-semibold',
                                                            statusClasses[status] ?? statusClasses.rejected,
                                                        )}
                                                    >
                                                        {mappingStatusLabel(status)}: {count}
                                                    </span>
                                                ))}
                                            </div>
                                        </div>
                                    </div>
                                    <MappingTable
                                        mappings={mappings}
                                        loading={mappingsLoading}
                                        error={mappingsError}
                                        expandedRows={expandedRows}
                                        setExpandedRows={setExpandedRows}
                                        canManage={can_manage_migration}
                                        role={role}
                                        onSignoff={setSignoffMapping}
                                    />
                                    {mappingsMeta && mappingsMeta.total_count > mappingsMeta.limit && (
                                        <div className="flex items-center justify-between border-t border-slate-200 p-3 text-sm dark:border-slate-800">
                                            <span className="text-slate-500 dark:text-slate-400">
                                                Page {currentPage} of {totalPages} · {mappingsMeta.total_count} mappings
                                            </span>
                                            <div className="flex gap-2">
                                                <button
                                                    type="button"
                                                    className={buttonSecondary}
                                                    disabled={mappingOffset === 0 || mappingsLoading}
                                                    onClick={() =>
                                                        setMappingOffset(
                                                            Math.max(0, mappingOffset - mappingsMeta.limit),
                                                        )
                                                    }
                                                >
                                                    Previous
                                                </button>
                                                <button
                                                    type="button"
                                                    className={buttonSecondary}
                                                    disabled={
                                                        mappingOffset + mappingsMeta.limit >=
                                                            mappingsMeta.total_count || mappingsLoading
                                                    }
                                                    onClick={() => setMappingOffset(mappingOffset + mappingsMeta.limit)}
                                                >
                                                    Next
                                                </button>
                                            </div>
                                        </div>
                                    )}
                                </section>
                            </>
                        )}
                    </div>
                </div>
            </div>
            {signoffMapping && selectedBatchId && (
                <SignoffModal
                    mapping={signoffMapping}
                    role={role}
                    onClose={() => setSignoffMapping(null)}
                    onComplete={async () => {
                        setSignoffMapping(null);
                        await loadMappings(selectedBatchId, mappingOffset);
                        await loadBatchDetail(selectedBatchId);
                    }}
                />
            )}
        </AppLayout>
    );
}

function BatchInventoryPanel({
    detail,
    loading,
    error,
    onGenerate,
    generating,
    canManage,
    generationMessage,
}: {
    detail: MigrationBatchDetail | null;
    loading: boolean;
    error: string | null;
    onGenerate: () => void;
    generating: boolean;
    canManage: boolean;
    generationMessage: string | null;
}) {
    if (loading) {
        return (
            <section
                className="rounded-2xl border border-slate-200 bg-white p-5 shadow-sm dark:border-slate-800 dark:bg-slate-900"
                aria-live="polite"
            >
                <div className="flex items-center gap-3 text-sm text-slate-600 dark:text-slate-300">
                    <Loader2 className="h-4 w-4 animate-spin" /> Loading batch source inventory…
                </div>
            </section>
        );
    }
    if (error) {
        return (
            <section
                className="rounded-2xl border border-red-200 bg-red-50 p-5 shadow-sm dark:border-red-900 dark:bg-red-950/30"
                role="alert"
            >
                <h2 className="font-semibold text-red-900 dark:text-red-100">Batch inventory unavailable</h2>
                <p className="mt-1 text-sm text-red-800 dark:text-red-200">{error}</p>
            </section>
        );
    }
    if (!detail) return null;

    const authority = detail.workspace_authority;
    const members = Array.isArray(detail.artifact?.metadata?.members) ? detail.artifact.metadata.members : [];
    const inventoryTruncated = detail.inventory.object_count > detail.inventory.objects.length;

    return (
        <section className="overflow-hidden rounded-2xl border border-slate-200 bg-white shadow-sm dark:border-slate-800 dark:bg-slate-900">
            <div className="border-b border-slate-200 p-4 dark:border-slate-800">
                <div className="flex flex-col gap-4 lg:flex-row lg:items-start lg:justify-between">
                    <div>
                        <div className="flex flex-wrap items-center gap-2">
                            <h2 className="text-base font-semibold text-slate-950 dark:text-slate-50">
                                Source inventory
                            </h2>
                            <StatusBadge status={detail.batch.status} />
                            {authority && (
                                <span className="rounded-full border border-violet-200 bg-violet-50 px-2 py-0.5 text-[11px] font-semibold text-violet-800 dark:border-violet-900 dark:bg-violet-950/40 dark:text-violet-200">
                                    {titleize(authority.current_authoritative_system)} authoritative ·{' '}
                                    {titleize(authority.migration_interaction_mode)}
                                </span>
                            )}
                        </div>
                        <p className="mt-1 max-w-3xl text-sm leading-6 text-slate-600 dark:text-slate-300">
                            Immutable file evidence and normalized source objects. Quarantined and non-goal rows remain
                            visible; they are never silently dropped.
                        </p>
                    </div>
                    <div className="flex flex-col items-stretch gap-2 sm:flex-row lg:flex-col xl:flex-row">
                        <button
                            type="button"
                            className={buttonPrimary}
                            onClick={onGenerate}
                            disabled={!canManage || generating || detail.batch.status !== 'mapping_review'}
                        >
                            {generating && <Loader2 className="h-4 w-4 animate-spin" />}
                            {generating ? 'Generating proposals…' : 'Generate mapping proposals'}
                        </button>
                    </div>
                </div>
                {detail.batch.status !== 'mapping_review' && (
                    <p className="mt-3 rounded-lg border border-amber-200 bg-amber-50 p-3 text-sm text-amber-900 dark:border-amber-900 dark:bg-amber-950/30 dark:text-amber-100">
                        Mapping proposals can be generated only while the batch is in mapping review. Current batch
                        status is <strong>{mappingStatusLabel(detail.batch.status)}</strong>.
                    </p>
                )}
                {generationMessage && (
                    <p
                        className="mt-3 rounded-lg border border-sky-200 bg-sky-50 p-3 text-sm text-sky-900 dark:border-sky-900 dark:bg-sky-950/30 dark:text-sky-100"
                        role="status"
                    >
                        {generationMessage}
                    </p>
                )}
            </div>

            <div className="grid gap-4 p-4 lg:grid-cols-3">
                <div className="rounded-xl bg-slate-50 p-4 dark:bg-slate-950/60">
                    <h3 className="text-xs font-semibold uppercase tracking-wide text-slate-500 dark:text-slate-400">
                        Batch evidence
                    </h3>
                    <dl className="mt-3 space-y-2 text-sm">
                        <div className="flex justify-between gap-3">
                            <dt className="text-slate-500">Mode</dt>
                            <dd className="font-medium text-slate-900 dark:text-slate-100">
                                {titleize(detail.batch.migration_mode)}
                            </dd>
                        </div>
                        <div className="flex justify-between gap-3">
                            <dt className="text-slate-500">Cutoff</dt>
                            <dd className="font-medium text-slate-900 dark:text-slate-100">
                                {detail.batch.cutoff_date}
                            </dd>
                        </div>
                        <div className="flex justify-between gap-3">
                            <dt className="text-slate-500">Lane</dt>
                            <dd className="font-medium text-slate-900 dark:text-slate-100">
                                {titleize(detail.batch.import_lane)}
                            </dd>
                        </div>
                        <div>
                            <dt className="text-slate-500">Snapshot SHA-256</dt>
                            <dd className="mt-1 break-all font-mono text-xs text-slate-700 dark:text-slate-300">
                                {hashText(detail.batch.source_snapshot_sha256)}
                            </dd>
                        </div>
                    </dl>
                </div>
                <div className="rounded-xl bg-slate-50 p-4 dark:bg-slate-950/60">
                    <h3 className="text-xs font-semibold uppercase tracking-wide text-slate-500 dark:text-slate-400">
                        Artifact
                    </h3>
                    <dl className="mt-3 space-y-2 text-sm">
                        <div className="flex justify-between gap-3">
                            <dt className="text-slate-500">File</dt>
                            <dd className="break-all text-right font-medium text-slate-900 dark:text-slate-100">
                                {detail.artifact?.filename ?? 'Unavailable'}
                            </dd>
                        </div>
                        <div className="flex justify-between gap-3">
                            <dt className="text-slate-500">Kind</dt>
                            <dd className="font-medium text-slate-900 dark:text-slate-100">
                                {titleize(detail.artifact?.artifact_kind)}
                            </dd>
                        </div>
                        <div className="flex justify-between gap-3">
                            <dt className="text-slate-500">Size</dt>
                            <dd className="font-medium text-slate-900 dark:text-slate-100">
                                {formatBytes(detail.artifact?.byte_size)}
                            </dd>
                        </div>
                        <div className="flex justify-between gap-3">
                            <dt className="text-slate-500">Parser</dt>
                            <dd className="font-medium text-slate-900 dark:text-slate-100">
                                {detail.artifact?.parser_version ?? 'Unavailable'}
                            </dd>
                        </div>
                        <div>
                            <dt className="text-slate-500">Payload SHA-256</dt>
                            <dd className="mt-1 break-all font-mono text-xs text-slate-700 dark:text-slate-300">
                                {detail.artifact?.payload_sha256 ?? 'Unavailable'}
                            </dd>
                        </div>
                    </dl>
                </div>
                <div className="rounded-xl bg-slate-50 p-4 dark:bg-slate-950/60">
                    <h3 className="text-xs font-semibold uppercase tracking-wide text-slate-500 dark:text-slate-400">
                        Normalization operation
                    </h3>
                    <dl className="mt-3 space-y-2 text-sm">
                        <div className="flex justify-between gap-3">
                            <dt className="text-slate-500">Status</dt>
                            <dd className="font-medium text-slate-900 dark:text-slate-100">
                                {titleize(detail.operation?.status)}
                            </dd>
                        </div>
                        <div className="flex justify-between gap-3">
                            <dt className="text-slate-500">Attempts</dt>
                            <dd className="font-medium text-slate-900 dark:text-slate-100">
                                {detail.operation?.attempt_count ?? 0}
                            </dd>
                        </div>
                        <div className="flex justify-between gap-3">
                            <dt className="text-slate-500">Objects</dt>
                            <dd className="font-medium text-slate-900 dark:text-slate-100">
                                {detail.inventory.object_count}
                            </dd>
                        </div>
                        <div className="flex justify-between gap-3">
                            <dt className="text-slate-500">Quarantined</dt>
                            <dd className="font-medium text-amber-700 dark:text-amber-300">
                                {detail.inventory.quarantined_count}
                            </dd>
                        </div>
                        <div className="flex justify-between gap-3">
                            <dt className="text-slate-500">Non-goals skipped</dt>
                            <dd className="font-medium text-slate-900 dark:text-slate-100">
                                {detail.inventory.skipped_non_goal_count}
                            </dd>
                        </div>
                    </dl>
                    {detail.operation?.failure_reason && (
                        <p className="mt-3 rounded-lg bg-red-50 p-2 text-xs text-red-800 dark:bg-red-950/40 dark:text-red-200">
                            {detail.operation.failure_reason}
                        </p>
                    )}
                </div>
            </div>

            <div className="border-t border-slate-200 p-4 dark:border-slate-800">
                <h3 className="text-sm font-semibold text-slate-950 dark:text-slate-50">
                    Inventory by source object type
                </h3>
                <div className="mt-3 overflow-x-auto rounded-xl border border-slate-200 dark:border-slate-800">
                    <table
                        className="min-w-[720px] w-full border-collapse text-left text-sm"
                        aria-label="Migration inventory by object type"
                    >
                        <thead className="bg-slate-50 text-xs uppercase tracking-wide text-slate-500 dark:bg-slate-950/60 dark:text-slate-400">
                            <tr>
                                <th scope="col" className="px-3 py-2">
                                    Source type
                                </th>
                                <th scope="col" className="px-3 py-2">
                                    Objects
                                </th>
                                <th scope="col" className="px-3 py-2">
                                    Present
                                </th>
                                <th scope="col" className="px-3 py-2">
                                    Not present
                                </th>
                                <th scope="col" className="px-3 py-2">
                                    Quarantined
                                </th>
                                <th scope="col" className="px-3 py-2">
                                    Non-goal skipped
                                </th>
                            </tr>
                        </thead>
                        <tbody className="divide-y divide-slate-100 dark:divide-slate-800">
                            {detail.inventory.by_type.length === 0 ? (
                                <tr>
                                    <td
                                        colSpan={6}
                                        className="px-3 py-4 text-center text-slate-500 dark:text-slate-400"
                                    >
                                        No normalized source objects are present in this batch.
                                    </td>
                                </tr>
                            ) : (
                                detail.inventory.by_type.map((row) => (
                                    <tr key={row.source_object_type}>
                                        <th
                                            scope="row"
                                            className="px-3 py-2 font-medium text-slate-900 dark:text-slate-100"
                                        >
                                            {titleize(row.source_object_type)}
                                        </th>
                                        <td className="px-3 py-2">{row.object_count}</td>
                                        <td className="px-3 py-2">{row.present_count}</td>
                                        <td className="px-3 py-2">{row.not_present_count}</td>
                                        <td
                                            className={cx(
                                                'px-3 py-2',
                                                row.quarantined_count > 0 &&
                                                    'font-semibold text-amber-700 dark:text-amber-300',
                                            )}
                                        >
                                            {row.quarantined_count}
                                        </td>
                                        <td className="px-3 py-2">{row.skipped_non_goal_count}</td>
                                    </tr>
                                ))
                            )}
                        </tbody>
                    </table>
                </div>

                {members.length > 0 && (
                    <details className="mt-4 rounded-xl border border-slate-200 p-3 dark:border-slate-800">
                        <summary className="cursor-pointer text-sm font-semibold text-slate-900 focus:outline-none focus:ring-2 focus:ring-teal-500 dark:text-slate-100">
                            Archive members ({members.length})
                        </summary>
                        <div className="mt-3 overflow-x-auto">
                            <table
                                className="min-w-[560px] w-full text-left text-xs"
                                aria-label="Migration source archive members"
                            >
                                <thead className="text-slate-500 dark:text-slate-400">
                                    <tr>
                                        <th scope="col" className="py-1 pr-3">
                                            Member
                                        </th>
                                        <th scope="col" className="py-1 pr-3">
                                            Kind
                                        </th>
                                        <th scope="col" className="py-1 pr-3">
                                            Rows
                                        </th>
                                        <th scope="col" className="py-1">
                                            Hash
                                        </th>
                                    </tr>
                                </thead>
                                <tbody>
                                    {members.map((member: Record<string, any>, index: number) => (
                                        <tr
                                            key={`${member.name ?? member.filename ?? index}`}
                                            className="border-t border-slate-100 dark:border-slate-800"
                                        >
                                            <td className="break-all py-1.5 pr-3 font-medium text-slate-800 dark:text-slate-200">
                                                {String(member.name ?? member.filename ?? `member-${index + 1}`)}
                                            </td>
                                            <td className="py-1.5 pr-3">
                                                {titleize(String(member.kind ?? member.artifact_kind ?? 'unknown'))}
                                            </td>
                                            <td className="py-1.5 pr-3">
                                                {String(member.row_count ?? member.rows ?? '—')}
                                            </td>
                                            <td className="break-all py-1.5 font-mono text-[11px]">
                                                {String(member.sha256 ?? member.payload_sha256 ?? '—')}
                                            </td>
                                        </tr>
                                    ))}
                                </tbody>
                            </table>
                        </div>
                    </details>
                )}

                <details className="mt-4 rounded-xl border border-slate-200 p-3 dark:border-slate-800">
                    <summary className="cursor-pointer text-sm font-semibold text-slate-900 focus:outline-none focus:ring-2 focus:ring-teal-500 dark:text-slate-100">
                        Source object preview ({detail.inventory.objects.length}
                        {inventoryTruncated ? ` of ${detail.inventory.object_count}` : ''})
                    </summary>
                    {inventoryTruncated && (
                        <p className="mt-2 text-xs text-amber-700 dark:text-amber-300">
                            Preview is bounded to the first {detail.inventory.preview_limit} objects. Aggregate counts
                            above remain complete.
                        </p>
                    )}
                    <div className="mt-3 overflow-x-auto">
                        <table
                            className="min-w-[860px] w-full text-left text-xs"
                            aria-label="Migration source object inventory preview"
                        >
                            <thead className="text-slate-500 dark:text-slate-400">
                                <tr>
                                    <th scope="col" className="py-1 pr-3">
                                        Type
                                    </th>
                                    <th scope="col" className="py-1 pr-3">
                                        Source evidence
                                    </th>
                                    <th scope="col" className="py-1 pr-3">
                                        Presence
                                    </th>
                                    <th scope="col" className="py-1 pr-3">
                                        Disposition
                                    </th>
                                    <th scope="col" className="py-1">
                                        Payload hash
                                    </th>
                                </tr>
                            </thead>
                            <tbody>
                                {detail.inventory.objects.map((object) => (
                                    <tr
                                        key={object.id}
                                        className={cx(
                                            'border-t border-slate-100 align-top dark:border-slate-800',
                                            object.disposition === 'quarantined' &&
                                                'bg-amber-50/70 dark:bg-amber-950/20',
                                        )}
                                    >
                                        <th
                                            scope="row"
                                            className="py-2 pr-3 font-medium text-slate-900 dark:text-slate-100"
                                        >
                                            {titleize(object.source_object_type)}
                                        </th>
                                        <td className="max-w-md py-2 pr-3">
                                            <div className="break-words text-slate-800 dark:text-slate-200">
                                                {scalarEntries(object.summary.fields)
                                                    .slice(0, 5)
                                                    .map(([key, value]) => `${key}: ${value}`)
                                                    .join(' · ') ||
                                                    object.source_object_id ||
                                                    'No scalar source fields'}
                                            </div>
                                            {object.summary.source && (
                                                <div className="mt-1 text-[11px] text-slate-500 dark:text-slate-400">
                                                    {scalarEntries(object.summary.source)
                                                        .map(([key, value]) => `${key}: ${value}`)
                                                        .join(' · ')}
                                                </div>
                                            )}
                                        </td>
                                        <td className="py-2 pr-3">{titleize(object.presence_state)}</td>
                                        <td className="py-2 pr-3">
                                            <span
                                                className={cx(
                                                    'font-medium',
                                                    object.disposition === 'quarantined'
                                                        ? 'text-amber-800 dark:text-amber-200'
                                                        : 'text-slate-700 dark:text-slate-300',
                                                )}
                                            >
                                                {titleize(object.disposition)}
                                            </span>
                                            {object.exception_reason_code && (
                                                <div className="mt-1 text-[11px] text-amber-700 dark:text-amber-300">
                                                    {object.exception_reason_code}
                                                </div>
                                            )}
                                        </td>
                                        <td className="break-all py-2 font-mono text-[11px] text-slate-500 dark:text-slate-400">
                                            {object.payload_sha256}
                                        </td>
                                    </tr>
                                ))}
                            </tbody>
                        </table>
                    </div>
                </details>
            </div>
        </section>
    );
}

function MappingTable({
    mappings,
    loading,
    error,
    expandedRows,
    setExpandedRows,
    canManage,
    role,
    onSignoff,
}: {
    mappings: MigrationMapping[];
    loading: boolean;
    error: string | null;
    expandedRows: Set<string>;
    setExpandedRows: (rows: Set<string>) => void;
    canManage: boolean;
    role: string | null;
    onSignoff: (mapping: MigrationMapping) => void;
}) {
    const toggle = (id: string) => {
        const next = new Set(expandedRows);
        if (next.has(id)) next.delete(id);
        else next.add(id);
        setExpandedRows(next);
    };

    if (loading) {
        return (
            <div className="flex items-center gap-3 p-5 text-sm text-slate-600 dark:text-slate-300" aria-live="polite">
                <Loader2 className="h-4 w-4 animate-spin" /> Loading mapping proposals…
            </div>
        );
    }
    if (error) {
        return (
            <div className="p-5" role="alert">
                <div className="rounded-xl border border-red-200 bg-red-50 p-4 text-sm text-red-800 dark:border-red-900 dark:bg-red-950/40 dark:text-red-200">
                    Mapping proposals unavailable: {error}
                </div>
            </div>
        );
    }
    if (mappings.length === 0) {
        return (
            <div className="p-5">
                <div className="rounded-xl border border-dashed border-slate-300 p-6 text-center dark:border-slate-700">
                    <Info className="mx-auto h-8 w-8 text-slate-300 dark:text-slate-600" />
                    <h3 className="mt-2 font-semibold text-slate-900 dark:text-slate-100">No mapping proposals yet</h3>
                    <p className="mx-auto mt-1 max-w-xl text-sm text-slate-500 dark:text-slate-400">
                        Generate proposals after reviewing the source inventory. Generation is deterministic and
                        replay-safe; it never approves or applies a mapping.
                    </p>
                </div>
            </div>
        );
    }

    return (
        <div className="overflow-x-auto">
            <table
                className="min-w-[980px] w-full border-collapse text-left text-sm"
                aria-label="QuickBooks migration mapping review"
            >
                <thead className="bg-slate-50 text-xs uppercase tracking-wide text-slate-500 dark:bg-slate-950/60 dark:text-slate-400">
                    <tr>
                        <th scope="col" className="w-10 px-3 py-3">
                            <span className="sr-only">Expand</span>
                        </th>
                        <th scope="col" className="px-3 py-3">
                            Subject
                        </th>
                        <th scope="col" className="px-3 py-3">
                            Source evidence
                        </th>
                        <th scope="col" className="px-3 py-3">
                            Proposal
                        </th>
                        <th scope="col" className="px-3 py-3">
                            Exceptions and collisions
                        </th>
                        <th scope="col" className="px-3 py-3">
                            Signoff
                        </th>
                    </tr>
                </thead>
                <tbody className="divide-y divide-slate-100 dark:divide-slate-800">
                    {mappings.map((mapping) => {
                        const expanded = expandedRows.has(mapping.state_id);
                        const exceptions = mappingExceptionReasons(mapping);
                        const collisions = collisionCandidates(mapping);
                        const open =
                            mapping.status === 'proposed' ||
                            mapping.status === 'needs_review' ||
                            mapping.status === 'stale_requires_reapproval';
                        const privileged = mapping.subject_type === 'tax_code' || mapping.subject_type === 'currency';
                        const adminBlocked = privileged && role === 'admin';
                        return (
                            <FragmentRow
                                key={mapping.state_id}
                                mapping={mapping}
                                expanded={expanded}
                                toggle={() => toggle(mapping.state_id)}
                                exceptions={exceptions}
                                collisionCount={collisions.length}
                                open={open}
                                canManage={canManage}
                                adminBlocked={adminBlocked}
                                onSignoff={() => onSignoff(mapping)}
                            />
                        );
                    })}
                </tbody>
            </table>
        </div>
    );
}

function FragmentRow({
    mapping,
    expanded,
    toggle,
    exceptions,
    collisionCount,
    open,
    canManage,
    adminBlocked,
    onSignoff,
}: {
    mapping: MigrationMapping;
    expanded: boolean;
    toggle: () => void;
    exceptions: string[];
    collisionCount: number;
    open: boolean;
    canManage: boolean;
    adminBlocked: boolean;
    onSignoff: () => void;
}) {
    const attrs = mapping.source_display_metadata?.proposed_target_attributes ?? {};
    const source = mapping.source_display_metadata?.source ?? {};
    const terminalType = terminalDecisionType(mapping);
    const terminalSummary = terminalDecisionSummary(mapping);
    const terminalBadge = terminalDecisionBadgeLabel(mapping);
    const quarantined = terminalType === 'quarantine';
    return (
        <>
            <tr className={cx('align-top', quarantined && 'bg-amber-50/70 dark:bg-amber-950/20')}>
                <td className="px-3 py-3">
                    <button
                        type="button"
                        onClick={toggle}
                        aria-expanded={expanded}
                        aria-controls={`mapping-detail-${mapping.state_id}`}
                        aria-label={`${expanded ? 'Collapse' : 'Expand'} ${migrationSubjectLabel(mapping)} evidence`}
                        className="flex h-9 w-9 items-center justify-center rounded-lg text-slate-500 hover:bg-slate-100 focus:outline-none focus:ring-2 focus:ring-teal-500 dark:text-slate-400 dark:hover:bg-slate-800"
                    >
                        {expanded ? <ChevronDown className="h-4 w-4" /> : <ChevronRight className="h-4 w-4" />}
                    </button>
                </td>
                <th scope="row" className="px-3 py-3">
                    <div className="font-semibold text-slate-950 dark:text-slate-50">
                        {migrationSubjectLabel(mapping)}
                    </div>
                    <div className="mt-1 flex flex-wrap gap-1 text-xs text-slate-500 dark:text-slate-400">
                        <span className="rounded bg-slate-100 px-1.5 py-0.5 dark:bg-slate-800">
                            {titleize(mapping.subject_type)}
                        </span>
                        <span className="rounded bg-slate-100 px-1.5 py-0.5 dark:bg-slate-800">
                            {titleize(String(mapping.source_display_metadata?.object_type ?? 'policy'))}
                        </span>
                    </div>
                </th>
                <td className="max-w-xs px-3 py-3">
                    <div className="break-words text-xs leading-5 text-slate-700 dark:text-slate-300">
                        {scalarEntries(attrs)
                            .slice(0, 5)
                            .map(([key, value]) => (
                                <div key={key}>
                                    <span className="font-medium text-slate-500 dark:text-slate-400">{key}:</span>{' '}
                                    {value}
                                </div>
                            ))}
                    </div>
                    <div className="mt-1 text-[11px] text-slate-500 dark:text-slate-400">
                        {[source.member_name, source.sheet_name, source.row_number && `row ${source.row_number}`]
                            .filter(Boolean)
                            .join(' · ') || 'Batch-policy subject'}
                    </div>
                </td>
                <td className="max-w-xs px-3 py-3">
                    <div className="text-sm font-medium text-slate-800 dark:text-slate-200">
                        {mappingProposalSummary(mapping)}
                    </div>
                    {terminalSummary ? (
                        <div
                            className={cx(
                                'mt-1 text-xs font-medium',
                                terminalType === 'quarantine'
                                    ? 'text-amber-700 dark:text-amber-300'
                                    : mapping.status === 'approved'
                                      ? 'text-emerald-700 dark:text-emerald-300'
                                      : 'text-slate-600 dark:text-slate-300',
                            )}
                        >
                            {terminalSummary}
                        </div>
                    ) : (
                        <div className="mt-1 text-xs text-sky-700 dark:text-sky-300">
                            Proposal only — no decision or application yet
                        </div>
                    )}
                    {mapping.confidence_basis_points != null && (
                        <div className="mt-1 text-xs text-slate-500 dark:text-slate-400">
                            Confidence evidence: {(mapping.confidence_basis_points / 100).toFixed(0)}%
                        </div>
                    )}
                </td>
                <td className="max-w-sm px-3 py-3">
                    {exceptions.length === 0 && collisionCount === 0 ? (
                        <span className="inline-flex items-center gap-1 text-xs text-emerald-700 dark:text-emerald-300">
                            <CheckCircle2 className="h-3.5 w-3.5" /> No exception evidence
                        </span>
                    ) : (
                        <div className="space-y-1">
                            {exceptions.slice(0, 3).map((reason) => (
                                <div
                                    key={reason}
                                    className="flex gap-1.5 text-xs leading-5 text-amber-800 dark:text-amber-200"
                                >
                                    <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" /> <span>{reason}</span>
                                </div>
                            ))}
                            {collisionCount > 0 && (
                                <div className="text-xs font-medium text-slate-600 dark:text-slate-300">
                                    {collisionCount} collision candidate(s) in evidence
                                </div>
                            )}
                            {exceptions.length > 3 && (
                                <div className="text-xs text-slate-500">+{exceptions.length - 3} more exception(s)</div>
                            )}
                        </div>
                    )}
                </td>
                <td className="px-3 py-3">
                    <div className="flex min-w-44 flex-col items-stretch gap-2">
                        <StatusBadge status={mapping.status} />
                        <div className="text-xs text-slate-500 dark:text-slate-400">
                            Version {mapping.mapping_version}
                        </div>
                        {terminalBadge && (
                            <span
                                className={cx(
                                    'rounded-full border px-2 py-1 text-center text-[11px] font-semibold',
                                    terminalType === 'quarantine'
                                        ? 'border-amber-200 bg-amber-50 text-amber-800 dark:border-amber-900 dark:bg-amber-950/40 dark:text-amber-200'
                                        : terminalType === 'reject'
                                          ? 'border-red-200 bg-red-50 text-red-800 dark:border-red-900 dark:bg-red-950/40 dark:text-red-200'
                                          : 'border-emerald-200 bg-emerald-50 text-emerald-800 dark:border-emerald-900 dark:bg-emerald-950/40 dark:text-emerald-200',
                                )}
                            >
                                {terminalBadge}
                            </span>
                        )}
                        {open ? (
                            <button
                                type="button"
                                className={buttonSecondary}
                                disabled={!canManage || adminBlocked}
                                onClick={onSignoff}
                            >
                                Review and sign off
                            </button>
                        ) : (
                            <span className="text-xs text-slate-500 dark:text-slate-400">
                                Terminal signoff recorded
                            </span>
                        )}
                        {adminBlocked && (
                            <div className="text-xs text-amber-700 dark:text-amber-300">
                                Owner/accountant required for this subject.
                            </div>
                        )}
                    </div>
                </td>
            </tr>
            {expanded && (
                <tr id={`mapping-detail-${mapping.state_id}`} className="bg-slate-50/70 dark:bg-slate-950/40">
                    <td colSpan={6} className="px-4 py-4">
                        <MappingDetailEvidence mapping={mapping} />
                    </td>
                </tr>
            )}
        </>
    );
}

function MappingDetailEvidence({ mapping }: { mapping: MigrationMapping }) {
    const collisions = collisionCandidates(mapping);
    return (
        <div className="grid gap-4 xl:grid-cols-2">
            <div className="rounded-xl border border-slate-200 bg-white p-3 dark:border-slate-800 dark:bg-slate-900">
                <h4 className="text-sm font-semibold text-slate-950 dark:text-slate-50">
                    Before: canonical source evidence
                </h4>
                <p className="mt-1 text-xs text-slate-500 dark:text-slate-400">
                    Dependency hash <code className="break-all font-mono">{mapping.dependency_input_sha256}</code> ·
                    mapping version {mapping.mapping_version}
                </p>
                <div className="mt-3 grid gap-3 md:grid-cols-2">
                    <div>
                        <h5 className="mb-2 text-xs font-semibold uppercase tracking-wide text-slate-500 dark:text-slate-400">
                            Dependency input
                        </h5>
                        <EvidenceTable
                            value={mapping.dependency_input_json}
                            caption={`Dependency input for ${migrationSubjectLabel(mapping)}`}
                        />
                    </div>
                    <div>
                        <h5 className="mb-2 text-xs font-semibold uppercase tracking-wide text-slate-500 dark:text-slate-400">
                            Proposed target attributes
                        </h5>
                        <EvidenceTable
                            value={mapping.source_display_metadata?.proposed_target_attributes}
                            caption={`Proposed target attributes for ${migrationSubjectLabel(mapping)}`}
                        />
                    </div>
                </div>
            </div>
            <div className="rounded-xl border border-slate-200 bg-white p-3 dark:border-slate-800 dark:bg-slate-900">
                <h4 className="text-sm font-semibold text-slate-950 dark:text-slate-50">
                    Collision and decision evidence
                </h4>
                {collisions.length > 0 ? (
                    <div className="mt-3 overflow-x-auto">
                        <table
                            className="min-w-[560px] w-full text-left text-xs"
                            aria-label={`Collision candidates for ${migrationSubjectLabel(mapping)}`}
                        >
                            <thead className="text-slate-500 dark:text-slate-400">
                                <tr>
                                    <th scope="col" className="py-1 pr-3">
                                        Existing target
                                    </th>
                                    <th scope="col" className="py-1 pr-3">
                                        Match
                                    </th>
                                    <th scope="col" className="py-1 pr-3">
                                        Active
                                    </th>
                                    <th scope="col" className="py-1">
                                        Fields
                                    </th>
                                </tr>
                            </thead>
                            <tbody>
                                {collisions.map((candidate) => (
                                    <tr
                                        key={candidate.id}
                                        className="border-t border-slate-100 align-top dark:border-slate-800"
                                    >
                                        <td className="max-w-xs py-2 pr-3">
                                            <div className="break-words font-medium text-slate-800 dark:text-slate-200">
                                                {collisionSummaryText(candidate)}
                                            </div>
                                            <div className="mt-1 break-all font-mono text-[11px] text-slate-500">
                                                {candidate.id}
                                            </div>
                                        </td>
                                        <td className="py-2 pr-3">
                                            {candidate.exact ? 'Exact' : 'Partial'}
                                            {candidate.strong_key ? ' · strong key' : ''}
                                        </td>
                                        <td className="py-2 pr-3">{candidate.active ? 'Active' : 'Inactive'}</td>
                                        <td className="py-2">{candidate.matched_fields.join(', ') || '—'}</td>
                                    </tr>
                                ))}
                            </tbody>
                        </table>
                    </div>
                ) : (
                    <p className="mt-3 text-xs text-slate-500 dark:text-slate-400">
                        No existing-target collision candidates in bounded evidence.
                    </p>
                )}
                <div className="mt-4">
                    <h5 className="text-xs font-semibold uppercase tracking-wide text-slate-500 dark:text-slate-400">
                        Immutable signoff history
                    </h5>
                    {mapping.decisions && mapping.decisions.length > 0 ? (
                        <ul className="mt-2 space-y-2">
                            {mapping.decisions.map((decision) => (
                                <li
                                    key={decision.id}
                                    className="rounded-lg border border-slate-200 p-2 text-xs dark:border-slate-800"
                                >
                                    <div className="font-semibold text-slate-800 dark:text-slate-200">
                                        {titleize(decision.decision_type)} by {decision.actor_capability}
                                    </div>
                                    <div className="mt-1 text-slate-500 dark:text-slate-400">
                                        Signed at {decision.signed_off_at ?? 'unknown'} · hash{' '}
                                        <code className="break-all font-mono">{decision.decision_sha256}</code>
                                    </div>
                                    {decision.target_diff_json && (
                                        <div className="mt-2 rounded bg-slate-50 p-2 dark:bg-slate-950/60">
                                            <EvidenceTable
                                                value={decision.target_diff_json}
                                                caption={`Decision target diff for ${migrationSubjectLabel(mapping)}`}
                                            />
                                        </div>
                                    )}
                                </li>
                            ))}
                        </ul>
                    ) : (
                        <p className="mt-2 text-xs text-slate-500 dark:text-slate-400">
                            No signoff decision has been recorded for this mapping.
                        </p>
                    )}
                </div>
            </div>
        </div>
    );
}

function SignoffModal({
    mapping,
    role,
    onClose,
    onComplete,
}: {
    mapping: MigrationMapping;
    role: string | null;
    onClose: () => void;
    onComplete: () => Promise<void>;
}) {
    const { workspace } = usePage<SharedProps>().props;
    const { showToast } = useToast();
    const slug = workspace?.slug ?? '';
    const options = useMemo(() => signoffOptions(mapping, role), [mapping, role]);
    const initialDecision = options.find((option) => option.enabled)?.value ?? 'quarantine';
    const activeCollisions = collisionCandidates(mapping).filter((candidate) => candidate.active);
    const initialReuseTarget =
        activeCollisions.find((candidate) => candidate.exact)?.id ?? activeCollisions[0]?.id ?? null;

    const [decisionType, setDecisionType] = useState<MigrationDecisionType>(initialDecision);
    const [reuseTargetId, setReuseTargetId] = useState<string | null>(initialReuseTarget);
    const [resolutionReason, setResolutionReason] = useState('');
    const [accountantNote, setAccountantNote] = useState('');
    const [birTaxTreatment, setBirTaxTreatment] = useState('');
    const [rateSource, setRateSource] = useState('');
    const [sourceAmountBasis, setSourceAmountBasis] = useState('');
    const [homeAmountBasis, setHomeAmountBasis] = useState('');
    const [roundingPolicy, setRoundingPolicy] = useState('');
    const [submitting, setSubmitting] = useState(false);
    const [error, setError] = useState<string | null>(null);
    const [reuseTargetSnapshot, setReuseTargetSnapshot] = useState<Record<string, unknown> | null>(null);
    const [reuseTargetActive, setReuseTargetActive] = useState<boolean | null>(null);
    const [reuseTargetSnapshotLoading, setReuseTargetSnapshotLoading] = useState(false);
    const [reuseTargetSnapshotError, setReuseTargetSnapshotError] = useState<string | null>(null);
    const idempotencyKeyRef = useRef(crypto.randomUUID());

    useEffect(() => {
        setDecisionType(initialDecision);
        setReuseTargetId(initialReuseTarget);
        setResolutionReason('');
        setAccountantNote('');
        setBirTaxTreatment('');
        setRateSource('');
        setSourceAmountBasis('');
        setHomeAmountBasis('');
        setRoundingPolicy('');
        setError(null);
        setReuseTargetSnapshot(null);
        setReuseTargetActive(null);
        setReuseTargetSnapshotError(null);
        idempotencyKeyRef.current = crypto.randomUUID();
    }, [initialDecision, initialReuseTarget, mapping.mapping_id]);

    useEffect(() => {
        if (decisionType !== 'reuse_existing' || !reuseTargetId || !slug) {
            setReuseTargetSnapshot(null);
            setReuseTargetActive(null);
            setReuseTargetSnapshotLoading(false);
            setReuseTargetSnapshotError(null);
            return;
        }
        let cancelled = false;
        setReuseTargetSnapshot(null);
        setReuseTargetActive(null);
        setReuseTargetSnapshotLoading(true);
        setReuseTargetSnapshotError(null);
        void fetch(workspacePath(slug, `/migration/target-snapshots/${mapping.subject_type}/${reuseTargetId}`), {
            credentials: 'same-origin',
            headers: getJsonHeaders(),
        })
            .then(async (response) => {
                if (!response.ok)
                    throw new Error(await parseError(response, 'Could not load exact reuse target evidence'));
                return (await response.json()) as { active: boolean; snapshot: Record<string, unknown> };
            })
            .then((body) => {
                if (cancelled) return;
                setReuseTargetSnapshot(body.snapshot ?? null);
                setReuseTargetActive(body.active === true);
            })
            .catch((snapshotError) => {
                if (cancelled) return;
                setReuseTargetSnapshotError(
                    snapshotError instanceof Error
                        ? snapshotError.message
                        : 'Could not load exact reuse target evidence',
                );
            })
            .finally(() => {
                if (!cancelled) setReuseTargetSnapshotLoading(false);
            });
        return () => {
            cancelled = true;
        };
    }, [decisionType, mapping.subject_type, reuseTargetId, slug]);

    const selectedOption = options.find((option) => option.value === decisionType);
    const needBir = requiresBirEvidence(mapping, decisionType);
    const needCurrency = requiresCurrencyEvidence(mapping, decisionType);
    const reasonRequired =
        decisionType === 'reuse_existing' || decisionType === 'quarantine' || decisionType === 'reject';
    const missingReason = reasonRequired && resolutionReason.trim().length === 0;
    const missingBir = needBir && birTaxTreatment.trim().length === 0;
    const missingCurrency =
        needCurrency &&
        [rateSource, sourceAmountBasis, homeAmountBasis, roundingPolicy].some((value) => value.trim().length === 0);
    const missingReuseTarget = decisionType === 'reuse_existing' && !reuseTargetId;
    const decisionEvidence = useMemo(() => {
        const evidence: Record<string, string> = {};
        if (needBir && birTaxTreatment.trim()) evidence.bir_tax_treatment = birTaxTreatment.trim();
        if (
            needCurrency &&
            [rateSource, sourceAmountBasis, homeAmountBasis, roundingPolicy].every((value) => value.trim().length > 0)
        ) {
            evidence.rate_source = rateSource.trim();
            evidence.source_amount_basis = sourceAmountBasis.trim();
            evidence.home_amount_basis = homeAmountBasis.trim();
            evidence.rounding_policy = roundingPolicy.trim();
        }
        return Object.keys(evidence).length > 0 ? evidence : null;
    }, [needBir, needCurrency, birTaxTreatment, rateSource, sourceAmountBasis, homeAmountBasis, roundingPolicy]);
    const reuseSnapshotUnavailable =
        decisionType === 'reuse_existing' &&
        (reuseTargetSnapshotLoading ||
            reuseTargetSnapshotError !== null ||
            !reuseTargetSnapshot ||
            reuseTargetActive !== true);
    const cannotSubmit =
        submitting ||
        !selectedOption?.enabled ||
        missingReason ||
        missingBir ||
        missingCurrency ||
        missingReuseTarget ||
        reuseSnapshotUnavailable;
    const afterPreview = decisionPreview(mapping, decisionType, reuseTargetId, {
        resolutionReason: resolutionReason.trim() || null,
        decisionEvidence,
        reuseTargetSnapshot,
    });

    const submit = async () => {
        if (cannotSubmit || !slug) return;
        setSubmitting(true);
        setError(null);
        try {
            const response = await fetch(workspacePath(slug, `/migration/mappings/${mapping.mapping_id}/signoff`), {
                method: 'POST',
                credentials: 'same-origin',
                headers: getJsonHeaders(),
                body: JSON.stringify({
                    expected_mapping_version: mapping.mapping_version,
                    expected_dependency_input_sha256: mapping.dependency_input_sha256,
                    decision_type: decisionType,
                    decision_target_type: decisionType === 'reuse_existing' ? mapping.subject_type : null,
                    decision_target_id: decisionType === 'reuse_existing' ? reuseTargetId : null,
                    resolution_reason: resolutionReason.trim() || null,
                    accountant_note: accountantNote.trim() || null,
                    decision_evidence_json: decisionEvidence,
                    idempotency_key: idempotencyKeyRef.current,
                }),
            });
            if (!response.ok) throw new Error(await parseError(response, 'Mapping signoff failed'));
            const body = await response.json();
            showToast(
                body?.signoff?.idempotent_replay
                    ? 'Exact signoff replay loaded; no duplicate decision was recorded'
                    : `Immutable mapping signoff recorded as ${mappingStatusLabel(body?.signoff?.status ?? '')}`,
                { icon: 'success' },
            );
            await onComplete();
        } catch (submitError) {
            setError(submitError instanceof Error ? submitError.message : 'Mapping signoff failed');
        } finally {
            setSubmitting(false);
        }
    };

    return (
        <Modal
            open
            onClose={onClose}
            title={`Sign off ${migrationSubjectLabel(mapping)}`}
            description="Record one immutable mapping decision. This does not create or reuse target data, write journals, or touch the ledger."
            size="xl"
            mobile="fullscreen"
            footer={
                <div className="flex flex-col-reverse gap-2 sm:flex-row sm:justify-end">
                    <button type="button" className={buttonSecondary} onClick={onClose} disabled={submitting}>
                        Cancel
                    </button>
                    <button
                        type="button"
                        className={buttonPrimary}
                        onClick={() => void submit()}
                        disabled={cannotSubmit}
                    >
                        {submitting && <Loader2 className="h-4 w-4 animate-spin" />}
                        {submitting ? 'Recording signoff…' : 'Record explicit signoff'}
                    </button>
                </div>
            }
        >
            <div className="space-y-5 p-4">
                <div className="rounded-xl border border-sky-200 bg-sky-50 p-3 text-sm text-sky-950 dark:border-sky-900 dark:bg-sky-950/30 dark:text-sky-100">
                    <strong>Exact evidence required:</strong> version {mapping.mapping_version}, dependency hash{' '}
                    <code className="break-all font-mono text-xs">{mapping.dependency_input_sha256}</code>. If backend
                    evidence changed, signoff fails closed instead of applying stale intent.
                </div>

                <fieldset>
                    <legend className="text-sm font-semibold text-slate-950 dark:text-slate-50">
                        Choose one explicit decision
                    </legend>
                    <div className="mt-3 grid gap-3 lg:grid-cols-2">
                        {options.map((option) => (
                            <label
                                key={option.value}
                                className={cx(
                                    'flex min-h-24 cursor-pointer gap-3 rounded-xl border p-3 transition',
                                    decisionType === option.value
                                        ? 'border-teal-500 bg-teal-50 dark:bg-teal-950/30'
                                        : 'border-slate-200 bg-white dark:border-slate-800 dark:bg-slate-900',
                                    !option.enabled && 'cursor-not-allowed opacity-60',
                                )}
                            >
                                <input
                                    type="radio"
                                    name="migration-decision"
                                    value={option.value}
                                    checked={decisionType === option.value}
                                    disabled={!option.enabled || submitting}
                                    onChange={() => setDecisionType(option.value)}
                                    className="mt-1 h-4 w-4 border-slate-300 text-teal-700 focus:ring-teal-500"
                                />
                                <span>
                                    <span className="block text-sm font-semibold text-slate-900 dark:text-slate-100">
                                        {option.label}
                                    </span>
                                    <span className="mt-1 block text-xs leading-5 text-slate-600 dark:text-slate-300">
                                        {option.description}
                                    </span>
                                    {option.warningReason && (
                                        <span className="mt-1 block text-xs font-medium text-amber-700 dark:text-amber-300">
                                            {option.warningReason}
                                        </span>
                                    )}
                                    {!option.enabled && option.disabledReason && (
                                        <span className="mt-1 block text-xs font-medium text-amber-700 dark:text-amber-300">
                                            {option.disabledReason}
                                        </span>
                                    )}
                                </span>
                            </label>
                        ))}
                    </div>
                </fieldset>

                {decisionType === 'reuse_existing' && (
                    <div>
                        <label htmlFor="reuse-target" className={labelClass}>
                            Existing Books target to reuse
                        </label>
                        <select
                            id="reuse-target"
                            value={reuseTargetId ?? ''}
                            onChange={(event) => setReuseTargetId(event.target.value || null)}
                            className={inputClass}
                            disabled={submitting}
                        >
                            <option value="">Select an active collision candidate</option>
                            {activeCollisions.map((candidate) => (
                                <option key={candidate.id} value={candidate.id}>
                                    {collisionSummaryText(candidate)}
                                </option>
                            ))}
                        </select>
                        <p className="mt-1 text-xs text-slate-500 dark:text-slate-400">
                            Reuse means the later application lane may link this source object to the selected active
                            target. It does not link anything now.
                        </p>
                        {reuseTargetSnapshotLoading && (
                            <p className="mt-2 flex items-center gap-2 text-xs text-slate-500 dark:text-slate-400">
                                <Loader2 className="h-3.5 w-3.5 animate-spin" /> Loading exact reuse target evidence…
                            </p>
                        )}
                        {reuseTargetSnapshotError && (
                            <p className="mt-2 text-xs font-medium text-red-700 dark:text-red-300" role="alert">
                                Exact reuse target evidence unavailable: {reuseTargetSnapshotError}
                            </p>
                        )}
                        {!reuseTargetSnapshotLoading && !reuseTargetSnapshotError && reuseTargetActive === false && (
                            <p className="mt-2 text-xs font-medium text-amber-700 dark:text-amber-300">
                                This target is inactive now; backend reuse signoff cannot apply it.
                            </p>
                        )}
                    </div>
                )}

                <div className="grid gap-4 xl:grid-cols-2">
                    <div className="rounded-xl border border-slate-200 p-3 dark:border-slate-800">
                        <h3 className="text-sm font-semibold text-slate-950 dark:text-slate-50">
                            Before: source evidence
                        </h3>
                        <div className="mt-3">
                            <EvidenceTable
                                value={mapping.source_display_metadata?.proposed_target_attributes}
                                caption="Source evidence before migration signoff"
                            />
                        </div>
                    </div>
                    <div className="rounded-xl border border-slate-200 p-3 dark:border-slate-800">
                        <h3 className="text-sm font-semibold text-slate-950 dark:text-slate-50">
                            After: exact decision preview
                        </h3>
                        <p className="mt-1 text-xs text-slate-500 dark:text-slate-400">
                            Exact backend <code className="font-mono">target_diff_json</code> shape for the current
                            input{decisionType === 'reuse_existing' ? ' and live reuse-target snapshot' : ''}. No
                            application effect happens here.
                        </p>
                        <div className="mt-3">
                            <EvidenceTable value={afterPreview} caption="After-state mapping decision preview" />
                        </div>
                    </div>
                </div>

                <div>
                    <label htmlFor="resolution-reason" className={labelClass}>
                        Resolution reason{' '}
                        {reasonRequired ? (
                            <span className="text-red-500">required</span>
                        ) : (
                            <span className="font-normal text-slate-400">optional</span>
                        )}
                    </label>
                    <textarea
                        id="resolution-reason"
                        value={resolutionReason}
                        onChange={(event) => setResolutionReason(event.target.value)}
                        rows={3}
                        maxLength={2048}
                        className={inputClass}
                        placeholder="Explain why this create/reuse/quarantine/reject decision is correct"
                        disabled={submitting}
                    />
                    {missingReason && (
                        <p className="mt-1 text-xs text-amber-700 dark:text-amber-300">
                            A human-readable reason is required for reuse, quarantine, or rejection evidence.
                        </p>
                    )}
                </div>

                {needBir && (
                    <div className="rounded-xl border border-amber-200 bg-amber-50 p-3 dark:border-amber-900 dark:bg-amber-950/30">
                        <label htmlFor="bir-treatment" className={labelClass}>
                            Explicit BIR tax treatment evidence <span className="text-red-500">required</span>
                        </label>
                        <textarea
                            id="bir-treatment"
                            value={birTaxTreatment}
                            onChange={(event) => setBirTaxTreatment(event.target.value)}
                            rows={3}
                            maxLength={512}
                            className={inputClass}
                            placeholder="For example: VAT 12% treated as vatable output/input VAT with ATC …"
                            disabled={submitting}
                        />
                        <p className="mt-1 text-xs text-amber-800 dark:text-amber-200">
                            QuickBooks tax treatment is never silently mapped to BIR treatment.
                        </p>
                    </div>
                )}

                {needCurrency && (
                    <div className="rounded-xl border border-amber-200 bg-amber-50 p-3 dark:border-amber-900 dark:bg-amber-950/30">
                        <h3 className="text-sm font-semibold text-amber-950 dark:text-amber-100">
                            Foreign currency evidence required
                        </h3>
                        <div className="mt-3 grid gap-3 md:grid-cols-2">
                            <div>
                                <label htmlFor="rate-source" className={labelClass}>
                                    Rate source
                                </label>
                                <input
                                    id="rate-source"
                                    value={rateSource}
                                    onChange={(event) => setRateSource(event.target.value)}
                                    maxLength={512}
                                    className={inputClass}
                                    disabled={submitting}
                                />
                            </div>
                            <div>
                                <label htmlFor="rounding-policy" className={labelClass}>
                                    Rounding policy
                                </label>
                                <input
                                    id="rounding-policy"
                                    value={roundingPolicy}
                                    onChange={(event) => setRoundingPolicy(event.target.value)}
                                    maxLength={512}
                                    className={inputClass}
                                    disabled={submitting}
                                />
                            </div>
                            <div>
                                <label htmlFor="source-amount-basis" className={labelClass}>
                                    Source amount basis
                                </label>
                                <input
                                    id="source-amount-basis"
                                    value={sourceAmountBasis}
                                    onChange={(event) => setSourceAmountBasis(event.target.value)}
                                    maxLength={512}
                                    className={inputClass}
                                    disabled={submitting}
                                />
                            </div>
                            <div>
                                <label htmlFor="home-amount-basis" className={labelClass}>
                                    Home amount basis
                                </label>
                                <input
                                    id="home-amount-basis"
                                    value={homeAmountBasis}
                                    onChange={(event) => setHomeAmountBasis(event.target.value)}
                                    maxLength={512}
                                    className={inputClass}
                                    disabled={submitting}
                                />
                            </div>
                        </div>
                    </div>
                )}

                <div>
                    <label htmlFor="accountant-note" className={labelClass}>
                        Accountant note <span className="font-normal text-slate-400">optional</span>
                    </label>
                    <textarea
                        id="accountant-note"
                        value={accountantNote}
                        onChange={(event) => setAccountantNote(event.target.value)}
                        rows={3}
                        maxLength={8192}
                        className={inputClass}
                        placeholder="Additional audit note stored by hash in immutable decision evidence"
                        disabled={submitting}
                    />
                </div>

                {error && (
                    <div
                        role="alert"
                        className="rounded-xl border border-red-200 bg-red-50 p-3 text-sm text-red-800 dark:border-red-900 dark:bg-red-950/40 dark:text-red-200"
                    >
                        {error}
                    </div>
                )}
            </div>
        </Modal>
    );
}
