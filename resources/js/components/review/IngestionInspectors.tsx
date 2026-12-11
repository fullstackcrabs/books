import { useCallback, useEffect, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { FileSearch, Loader2 } from 'lucide-react';
import { fetchWorkspaceJson } from '@/components/review/api';
import { BankCommitPanel, type IngestionCompatibilityState } from '@/components/review/BankCommitPanel';
import { ReconciliationCommitPanel } from '@/components/review/ReconciliationCommitPanel';
import { RuleFeedbackPanel } from '@/components/review/RuleFeedbackPanel';
import { ExtractionEvidencePanel, ExtractionProvenanceOverview } from '@/components/review/ExtractionEvidencePanel';
import {
    EmptyValue,
    ErrorPanel,
    Field,
    formatBytes,
    formatDateTime,
    JsonDetails,
    shortHash,
    SkeletonRows,
    StateBadge,
    stateLabel,
} from '@/components/review/ingestionUi';
import { Modal } from '@/components/ui/Modal';
import { formatMoney } from '@/lib/money';
import type {
    AccountItem,
    FinancialAccountOption,
    IngestionEnvelope,
    IngestionEnvelopeDetail,
    IngestionEvent,
    IngestionItem,
    IngestionItemDetail,
    JsonValue,
    WorkspaceRole,
} from '@/types/books';

function Section({ title, children }: { title: string; children: ReactNode }) {
    return (
        <section className="border-t border-slate-200 pt-4 first:border-t-0 first:pt-0 dark:border-slate-800">
            <h3 className="text-xs font-semibold tracking-wide text-slate-500 uppercase dark:text-slate-400">
                {title}
            </h3>
            <div className="pt-3">{children}</div>
        </section>
    );
}

function asRecord(value: JsonValue | null | undefined): Record<string, JsonValue> | null {
    if (value && typeof value === 'object' && !Array.isArray(value)) return value as Record<string, JsonValue>;
    return null;
}

function EventTimeline({ events }: { events: IngestionEvent[] }) {
    if (events.length === 0) {
        return (
            <p className="text-sm text-slate-500 dark:text-slate-400">
                No ingestion events were returned for this record.
            </p>
        );
    }
    return (
        <ol className="space-y-3">
            {events.map((event) => (
                <li key={event.id} className="relative border-l-2 border-slate-200 pl-3 dark:border-slate-700">
                    <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                        <span className="text-xs font-semibold text-slate-900 dark:text-slate-100">
                            {event.event_type}
                        </span>
                        <span className="rounded-md bg-slate-100 px-1.5 py-0.5 text-[10px] font-medium text-slate-600 dark:bg-slate-800 dark:text-slate-300">
                            {event.axis}
                        </span>
                        <time className="text-[11px] text-slate-500 dark:text-slate-400">
                            {formatDateTime(event.created_at)}
                        </time>
                    </div>
                    {(event.previous_state || event.next_state) && (
                        <p className="mt-1 text-xs text-slate-600 dark:text-slate-300">
                            {stateLabel(event.previous_state)} → {stateLabel(event.next_state)}
                        </p>
                    )}
                    {event.reason && (
                        <p className="mt-1 text-xs wrap-anywhere text-slate-600 dark:text-slate-300">{event.reason}</p>
                    )}
                    <p className="mt-1 text-[11px] text-slate-500 dark:text-slate-400">
                        actor {event.actor_type}
                        {event.actor_user_id !== null ? ` · user ${event.actor_user_id}` : ''} · correlation{' '}
                        <span className="font-mono">{shortHash(event.correlation_id, 8)}</span>
                    </p>
                    {event.metadata !== null && (
                        <div className="mt-2">
                            <JsonDetails label="Event metadata" value={event.metadata} />
                        </div>
                    )}
                </li>
            ))}
        </ol>
    );
}

function LoadingDetail() {
    return (
        <div className="space-y-3">
            <div className="flex items-center gap-2 text-sm text-slate-600 dark:text-slate-300">
                <Loader2 className="h-4 w-4 animate-spin" />
                Loading provenance detail…
            </div>
            <SkeletonRows rows={4} />
        </div>
    );
}

export function EnvelopeInspector({
    slug,
    envelope,
    onClose,
}: {
    slug: string;
    envelope: IngestionEnvelope | null;
    onClose: () => void;
}) {
    const [detail, setDetail] = useState<IngestionEnvelopeDetail | null>(null);
    const [error, setError] = useState<string | null>(null);
    const [loading, setLoading] = useState(false);

    useEffect(() => {
        if (!envelope) {
            setDetail(null);
            setError(null);
            return;
        }
        let cancelled = false;
        setLoading(true);
        setError(null);
        setDetail(null);
        fetchWorkspaceJson<IngestionEnvelopeDetail>(slug, `/ingestion/envelopes/${envelope.id}`)
            .then((data) => {
                if (!cancelled) setDetail(data);
            })
            .catch((err: Error) => {
                if (!cancelled) setError(err.message);
            })
            .finally(() => {
                if (!cancelled) setLoading(false);
            });
        return () => {
            cancelled = true;
        };
    }, [slug, envelope]);

    const current = detail?.envelope ?? envelope;
    const title = current?.filename ?? 'Manual upload detail';

    return (
        <Modal
            open={Boolean(envelope)}
            onClose={onClose}
            title={title}
            description="Read-only source provenance, artifact hashes, and ingestion audit history."
            size="xl"
        >
            {!current ? null : loading ? (
                <LoadingDetail />
            ) : error ? (
                <ErrorPanel title="Could not load upload detail" message={error} />
            ) : (
                <div className="space-y-4">
                    <Section title="Upload identity and lifecycle">
                        <dl className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
                            <Field label="Ingestion state">
                                <StateBadge axis="ingestion" value={current.ingestion_state} />
                            </Field>
                            <Field label="Source channel">{current.source_channel}</Field>
                            <Field label="Target kind">{stateLabel(current.target_kind)}</Field>
                            <Field label="Filename">{current.filename ?? <EmptyValue />}</Field>
                            <Field label="Content type">{current.content_type ?? <EmptyValue />}</Field>
                            <Field label="Byte size">{formatBytes(current.byte_size)}</Field>
                            <Field label="Financial account ID" mono>
                                {current.financial_account_id ?? 'Unassigned'}
                            </Field>
                            <Field label="Source key" mono>
                                {current.source_key}
                            </Field>
                            <Field label="Idempotency key" mono>
                                {current.ingestion_idempotency_key}
                            </Field>
                            <Field label="Payload SHA-256" mono>
                                {current.payload_sha256}
                            </Field>
                            <Field label="Normalized payload SHA-256" mono>
                                {current.normalized_payload_sha256 ?? <EmptyValue />}
                            </Field>
                            <Field label="Parser version">{current.parser_version ?? <EmptyValue />}</Field>
                            <Field label="Normalizer version">{current.normalization_version ?? <EmptyValue />}</Field>
                            <Field label="Created">{formatDateTime(current.created_at)}</Field>
                            <Field label="Updated">{formatDateTime(current.updated_at)}</Field>
                            <Field label="Correlation ID" mono>
                                {current.correlation_id}
                            </Field>
                            {current.quarantine_reason && (
                                <Field label="Quarantine reason">{current.quarantine_reason}</Field>
                            )}
                            {current.removed_reason && <Field label="Removed reason">{current.removed_reason}</Field>}
                        </dl>
                    </Section>

                    <Section title="Extraction provenance">
                        {detail ? (
                            <ExtractionProvenanceOverview provenance={detail.extraction_provenance} />
                        ) : (
                            <SkeletonRows rows={2} />
                        )}
                    </Section>

                    <Section title={`Artifacts${detail ? ` · ${detail.artifacts.length}` : ''}`}>
                        {!detail || detail.artifacts.length === 0 ? (
                            <p className="text-sm text-slate-500 dark:text-slate-400">
                                No artifact metadata was returned for this upload.
                            </p>
                        ) : (
                            <div className="space-y-3">
                                {detail.artifacts.map((artifact) => (
                                    <article
                                        key={artifact.id}
                                        className="border-t border-slate-200 pt-3 first:border-t-0 first:pt-0 dark:border-slate-800"
                                    >
                                        <div className="flex flex-wrap items-center gap-2">
                                            <FileSearch className="h-4 w-4 text-[#2a9d8f]" />
                                            <h4 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                                                {stateLabel(artifact.artifact_kind)}
                                            </h4>
                                            <span className="text-xs text-slate-500 dark:text-slate-400">
                                                {artifact.content_type} · {formatBytes(artifact.byte_size)}
                                            </span>
                                        </div>
                                        <dl className="mt-3 grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
                                            <Field label="SHA-256" mono>
                                                {artifact.sha256}
                                            </Field>
                                            <Field label="Storage backend">{artifact.storage_backend}</Field>
                                            <Field label="Retention">{stateLabel(artifact.retention_state)}</Field>
                                            <Field label="Renderer name">
                                                {artifact.renderer_name ?? <EmptyValue />}
                                            </Field>
                                            <Field label="Renderer version">
                                                {artifact.renderer_version ?? <EmptyValue />}
                                            </Field>
                                            <Field label="Created">{formatDateTime(artifact.created_at)}</Field>
                                        </dl>
                                        <div className="mt-3">
                                            <JsonDetails
                                                label="Normalization transform metadata"
                                                value={artifact.normalized_transform}
                                            />
                                        </div>
                                    </article>
                                ))}
                            </div>
                        )}
                    </Section>

                    <Section title={`Audit history${detail ? ` · ${detail.events.length}` : ''}`}>
                        {detail ? <EventTimeline events={detail.events} /> : <EmptyValue />}
                    </Section>
                </div>
            )}
        </Modal>
    );
}

export function ItemInspector({
    slug,
    item,
    envelope,
    accounts,
    financialAccounts,
    compatibility,
    compatibilityError,
    accountsError,
    workspaceRole,
    onQueueChanged,
    onClose,
}: {
    slug: string;
    item: IngestionItem | null;
    envelope: IngestionEnvelope | null;
    accounts: AccountItem[] | null;
    financialAccounts: FinancialAccountOption[] | null;
    compatibility: IngestionCompatibilityState | null;
    compatibilityError: string | null;
    accountsError: string | null;
    workspaceRole: WorkspaceRole | undefined;
    onQueueChanged: () => void;
    onClose: () => void;
}) {
    const [detail, setDetail] = useState<IngestionItemDetail | null>(null);
    const [error, setError] = useState<string | null>(null);
    const [loading, setLoading] = useState(false);
    const itemId = item?.id ?? null;
    const detailSequenceRef = useRef(0);

    const loadDetail = useCallback(async () => {
        if (!itemId) return;
        const sequence = ++detailSequenceRef.current;
        setLoading(true);
        setError(null);
        try {
            const data = await fetchWorkspaceJson<IngestionItemDetail>(slug, `/ingestion/items/${itemId}`);
            if (sequence === detailSequenceRef.current) setDetail(data);
        } catch (err) {
            if (sequence === detailSequenceRef.current) setError(err instanceof Error ? err.message : String(err));
        } finally {
            if (sequence === detailSequenceRef.current) setLoading(false);
        }
    }, [slug, itemId]);

    useEffect(() => {
        setDetail(null);
        setError(null);
        if (!itemId) return;
        void loadDetail();
    }, [itemId, loadDetail]);

    const detailForCurrent = detail?.item.id === item?.id ? detail : null;
    const current = detailForCurrent?.item ?? item;
    const duplicate = current?.duplicate_metadata;
    const existingJournalMatch = asRecord(duplicate?.existing_journal_match ?? null);
    const rawPayload = current?.raw_payload ?? null;

    return (
        <Modal
            open={Boolean(item)}
            onClose={onClose}
            title={current ? current.description : 'Row detail'}
            description="Normalized row, provenance, duplicate metadata, explicit commit status, and audit history."
            size="xl"
        >
            {!current ? null : (
                <div className="space-y-4">
                    {error && <ErrorPanel title="Could not load row audit detail" message={error} />}
                    {loading && (
                        <div className="flex items-center gap-2 rounded-lg bg-slate-50 px-3 py-2 text-xs text-slate-600 dark:bg-slate-950/60 dark:text-slate-300">
                            <Loader2 className="h-3.5 w-3.5 animate-spin" />
                            Refreshing row detail…
                        </div>
                    )}

                    <Section title="Normalized row">
                        <dl className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
                            <Field label="Transaction date">{current.transaction_date}</Field>
                            <Field label="Amount">
                                <span
                                    className={
                                        current.direction === 'outflow'
                                            ? 'text-rose-700 dark:text-rose-300'
                                            : 'text-emerald-700 dark:text-emerald-300'
                                    }
                                >
                                    {formatMoney(current.amount, current.currency_code, { showCode: true })}
                                </span>
                            </Field>
                            <Field label="Direction">{stateLabel(current.direction)}</Field>
                            <Field label="Description">{current.description}</Field>
                            <Field label="Normalized description">{current.description_normalized}</Field>
                            <Field label="Payee">{current.payee_name ?? <EmptyValue />}</Field>
                            <Field label="Reference">{current.reference ?? <EmptyValue />}</Field>
                            <Field label="Strong reference">{current.strong_reference ?? <EmptyValue />}</Field>
                            <Field label="External line ID" mono>
                                {current.external_line_id ?? <EmptyValue />}
                            </Field>
                            <Field label="Parser row index">{current.row_index}</Field>
                            <Field label="Currency">{current.currency_code}</Field>
                            <Field label="Confidence">{current.confidence ?? 'Not returned'}</Field>
                        </dl>
                    </Section>

                    <Section title="Lifecycle axes">
                        <div className="flex flex-wrap gap-2">
                            <StateBadge axis="ingestion" value={current.ingestion_state} />
                            <StateBadge axis="review" value={current.review_state} />
                            <StateBadge axis="commit" value={current.commit_state} />
                        </div>
                        <dl className="mt-3 grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
                            <Field label="Version">{current.version}</Field>
                            <Field label="Created">{formatDateTime(current.created_at)}</Field>
                            <Field label="Updated">{formatDateTime(current.updated_at)}</Field>
                            <Field label="Correlation ID" mono>
                                {current.correlation_id}
                            </Field>
                            <Field label="Envelope">{envelope?.filename ?? current.envelope_id}</Field>
                            <Field label="Extraction ID" mono>
                                {current.extraction_id ?? 'Not extraction-linked'}
                            </Field>
                        </dl>
                    </Section>

                    <div id={`extraction-evidence-${current.id}`}>
                        <ExtractionEvidencePanel
                            slug={slug}
                            item={current}
                            artifacts={detailForCurrent?.artifacts ?? []}
                            provenance={detailForCurrent?.extraction_provenance ?? null}
                            provenanceLoading={detailForCurrent === null && !error}
                            events={detailForCurrent?.events ?? []}
                        />
                    </div>

                    <Section title="Duplicate and source metadata">
                        <dl className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
                            <Field label="Duplicate detected">
                                {duplicate?.duplicate_detected === undefined ? (
                                    <EmptyValue />
                                ) : duplicate.duplicate_detected ? (
                                    'Yes'
                                ) : (
                                    'No'
                                )}
                            </Field>
                            <Field label="Dedupe hash" mono>
                                {current.dedupe_hash}
                            </Field>
                            <Field label="Normalized strong reference">
                                {duplicate?.strong_reference_normalized ?? <EmptyValue />}
                            </Field>
                            <Field label="Within-upload dedupe row indexes">
                                {duplicate?.within_upload?.dedupe_row_indexes?.length
                                    ? duplicate.within_upload.dedupe_row_indexes.join(', ')
                                    : 'None reported'}
                            </Field>
                            <Field label="Within-upload strong-reference row indexes">
                                {duplicate?.within_upload?.strong_reference_row_indexes?.length
                                    ? duplicate.within_upload.strong_reference_row_indexes.join(', ')
                                    : 'None reported'}
                            </Field>
                            <Field label="Existing staging matches">
                                {duplicate?.existing_staging_matches?.length
                                    ? `${duplicate.existing_staging_matches.length} reported`
                                    : 'None reported'}
                            </Field>
                            <Field label="Existing journal match">
                                {typeof existingJournalMatch?.match_type === 'string'
                                    ? stateLabel(existingJournalMatch.match_type)
                                    : 'None reported'}
                            </Field>
                        </dl>
                        <div className="mt-3 grid gap-3 lg:grid-cols-2">
                            <JsonDetails label="Duplicate metadata" value={duplicate ?? null} />
                            <JsonDetails label="Raw source row payload" value={rawPayload} />
                        </div>
                    </Section>

                    <Section title="Correction feedback and learning provenance">
                        <RuleFeedbackPanel
                            slug={slug}
                            item={current}
                            envelope={detailForCurrent?.envelope ?? envelope}
                            detail={detailForCurrent}
                            detailLoading={loading}
                            accounts={accounts}
                            financialAccounts={financialAccounts}
                            workspaceRole={workspaceRole}
                            onDetailReload={loadDetail}
                            onQueueChanged={onQueueChanged}
                        />
                    </Section>

                    {(detailForCurrent?.envelope ?? envelope)?.target_kind === 'reconciliation_statement_candidate' ? (
                        <Section title="Commit status and reconciliation handoff">
                            <ReconciliationCommitPanel
                                slug={slug}
                                item={current}
                                envelope={detailForCurrent?.envelope ?? envelope}
                                events={detailForCurrent?.events ?? []}
                                financialAccounts={financialAccounts}
                                compatibility={compatibility}
                                compatibilityError={compatibilityError}
                                workspaceRole={workspaceRole}
                                evidenceAnchorId={`extraction-evidence-${current.id}`}
                                onDetailReload={loadDetail}
                                onQueueChanged={onQueueChanged}
                            />
                        </Section>
                    ) : (
                        <Section title="Commit status and bank-import handoff">
                            <BankCommitPanel
                                slug={slug}
                                item={current}
                                envelope={detailForCurrent?.envelope ?? envelope}
                                events={detailForCurrent?.events ?? []}
                                accounts={accounts}
                                financialAccounts={financialAccounts}
                                compatibility={compatibility}
                                compatibilityError={compatibilityError}
                                accountsError={accountsError}
                                workspaceRole={workspaceRole}
                                onDetailReload={loadDetail}
                                onQueueChanged={onQueueChanged}
                            />
                        </Section>
                    )}

                    <Section title={`Audit history${detail ? ` · ${detail.events.length}` : ''}`}>
                        {loading && !detail ? (
                            <SkeletonRows rows={3} />
                        ) : detail ? (
                            <EventTimeline events={detail.events} />
                        ) : (
                            <p className="text-sm text-slate-500 dark:text-slate-400">Audit events unavailable.</p>
                        )}
                    </Section>
                </div>
            )}
        </Modal>
    );
}
