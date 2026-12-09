import { AlertTriangle, ImageOff, ScanSearch } from 'lucide-react';
import { useEffect, useMemo, useState } from 'react';
import {
    bboxOverlayStyle,
    extractionLineFlags,
    extractionPageModelClaims,
    extractionProvenancePanelState,
    hasFinalNormalizedPageContract,
    hasRenderedPngPageContract,
    normalizedBBoxEvidence,
    numericConfidence,
} from '@/components/review/extractionEvidence';
import { EmptyValue, Field, formatBytes, formatDateTime, shortHash, stateLabel } from '@/components/review/ingestionUi';
import { workspacePath } from '@/types/books';
import type {
    ExtractionEvidenceCheck,
    ExtractionProvenanceDetail,
    IngestionArtifactSummary,
    IngestionEvent,
    IngestionItem,
} from '@/types/books';

function provenanceFact(label: string, value: string | number | null | undefined, mono = false) {
    return (
        <Field label={label} mono={mono}>
            {value === null || value === undefined || value === '' ? <EmptyValue /> : value}
        </Field>
    );
}

function evidenceTone(value: string | undefined): string {
    if (!value)
        return 'border-slate-200 bg-slate-50 text-slate-700 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300';
    if (value === 'error' || value === 'failed' || value === 'rejected') {
        return 'border-rose-200 bg-rose-50 text-rose-800 dark:border-rose-900/70 dark:bg-rose-950/40 dark:text-rose-200';
    }
    if (value === 'warning' || value === 'low') {
        return 'border-amber-200 bg-amber-50 text-amber-800 dark:border-amber-900/70 dark:bg-amber-950/40 dark:text-amber-200';
    }
    return 'border-emerald-200 bg-emerald-50 text-emerald-800 dark:border-emerald-900/70 dark:bg-emerald-950/40 dark:text-emerald-200';
}

function reasonList(values: Array<string | null | undefined>): string[] {
    return [...new Set(values.filter((value): value is string => Boolean(value?.trim())))];
}

export function latestReviewReasons(events: IngestionEvent[]): string[] {
    return reasonList(
        events
            .filter((event) => event.axis === 'review' && event.reason)
            .flatMap((event) => (event.reason ?? '').split(';')),
    );
}

function EvidenceQuality({
    provenance,
    reviewReasons,
}: {
    provenance: ExtractionProvenanceDetail;
    reviewReasons: string[];
}) {
    const evidence = provenance.evidence;
    const checks = (evidence?.checks ?? []).filter((check) => check.passed === false || check.severity !== 'info');
    const reasons = reasonList([
        ...(evidence?.reasons ?? []),
        ...(evidence?.hard_validation_errors ?? []),
        ...reviewReasons,
        ...(provenance.envelope.quarantine_reason ? [provenance.envelope.quarantine_reason] : []),
    ]);

    if (checks.length === 0 && reasons.length === 0) {
        return (
            <div className="rounded-lg border border-emerald-200 bg-emerald-50 px-3 py-2 text-xs text-emerald-800 dark:border-emerald-900/60 dark:bg-emerald-950/35 dark:text-emerald-200">
                No extraction warnings, evidence-quality errors, or review reasons were recorded.
            </div>
        );
    }

    return (
        <div className="space-y-2">
            {reasons.length > 0 && (
                <div className="flex flex-wrap gap-1.5" aria-label="Extraction evidence review reasons">
                    {reasons.map((reason) => (
                        <span
                            key={reason}
                            className="inline-flex max-w-full items-center rounded-md border border-amber-200 bg-amber-50 px-2 py-1 text-[11px] font-medium wrap-anywhere text-amber-900 dark:border-amber-900/70 dark:bg-amber-950/40 dark:text-amber-200"
                        >
                            {reason}
                        </span>
                    ))}
                </div>
            )}
            {checks.length > 0 && (
                <ul className="space-y-1.5">
                    {checks.map((check: ExtractionEvidenceCheck, index) => (
                        <li
                            key={`${check.name ?? 'check'}-${index}`}
                            className={`rounded-lg border px-2.5 py-2 text-xs ${evidenceTone(check.severity)}`}
                        >
                            <span className="font-semibold">{check.name ?? 'Unnamed extraction check'}</span>
                            <span className="ml-2 uppercase">{check.severity ?? 'severity unavailable'}</span>
                            {check.detail && <p className="mt-1 wrap-anywhere">{check.detail}</p>}
                        </li>
                    ))}
                </ul>
            )}
        </div>
    );
}

export function ExtractionProvenanceOverview({ provenance }: { provenance: ExtractionProvenanceDetail | null }) {
    if (!provenance) {
        return (
            <div className="rounded-lg border border-slate-200 bg-slate-50 px-3 py-2 text-sm text-slate-600 dark:border-slate-800 dark:bg-slate-950/50 dark:text-slate-300">
                Manual or unlinked upload — no extraction provenance is persisted.
            </div>
        );
    }
    const evidence = provenance.evidence;
    const coordinateTruthful = hasFinalNormalizedPageContract(evidence?.evidence_normalization);
    const pageModelClaims = extractionPageModelClaims(evidence?.pages);
    return (
        <div className="space-y-4">
            <dl className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
                {provenanceFact('Extraction ID', provenance.extraction_id, true)}
                {provenanceFact('Extraction row status', provenance.extraction_row?.status)}
                {provenanceFact('Extraction source', provenance.extraction_row?.source)}
                {provenanceFact('Evidence state', stateLabel(provenance.evidence_state))}
                {provenanceFact(
                    'Extraction created',
                    provenance.extraction_row ? formatDateTime(provenance.extraction_row.created_at) : null,
                )}
                {provenanceFact('Semantic input mode', provenance.envelope.semantic_input_mode)}
                {provenanceFact('Canonical envelope model', provenance.envelope.model_version)}
                {provenanceFact('Extraction row model (bridged)', evidence?.extraction_row_model)}
                {provenanceFact('Extraction result model', evidence?.model)}
                {provenanceFact('Rendered page models', pageModelClaims)}
                {provenanceFact('Canonical envelope prompt', provenance.envelope.prompt_version)}
                {provenanceFact('Extraction row prompt (bridged)', evidence?.extraction_row_prompt_version)}
                {provenanceFact('Extraction result prompt', evidence?.prompt_version)}
                {provenanceFact('Extraction bridge', provenance.envelope.extraction_version)}
                {provenanceFact('Parser version', provenance.envelope.parser_version)}
                {provenanceFact('Text normalization', provenance.envelope.normalization_version)}
                <Field label="Evidence coordinate contract" mono>
                    {coordinateTruthful ? 'final_normalized_page_1000 · normalization v1' : 'Unavailable or unproven'}
                </Field>
                {provenanceFact('Extraction result confidence', evidence?.confidence)}
                {provenanceFact('Extracted line count', evidence?.line_count)}
            </dl>
            {provenance.envelope.quarantine_reason && (
                <div className="rounded-lg border border-rose-200 bg-rose-50 px-3 py-2 text-sm wrap-anywhere text-rose-900 dark:border-rose-900/70 dark:bg-rose-950/35 dark:text-rose-200">
                    Quarantined: {provenance.envelope.quarantine_reason}
                </div>
            )}
            <EvidenceQuality provenance={provenance} reviewReasons={[]} />
        </div>
    );
}

function artifactPageLabel(pageIndex: number): string {
    return `Page ${pageIndex + 1}`;
}

export function ExtractionEvidencePanel({
    slug,
    item,
    artifacts,
    provenance,
    provenanceLoading,
    events,
}: {
    slug: string;
    item: IngestionItem;
    artifacts: IngestionArtifactSummary[];
    provenance: ExtractionProvenanceDetail | null;
    provenanceLoading: boolean;
    events: IngestionEvent[];
}) {
    const pageArtifacts = useMemo(
        () =>
            artifacts
                .filter((artifact) => artifact.artifact_kind === 'rendered_page' && artifact.page_index !== null)
                .sort((a, b) => (a.page_index ?? 0) - (b.page_index ?? 0)),
        [artifacts],
    );
    const firstArtifactPage = pageArtifacts[0]?.page_index ?? null;
    const initialPage = item.page ?? firstArtifactPage;
    const [selectedPage, setSelectedPage] = useState<number | null>(initialPage);
    const [imageFailed, setImageFailed] = useState(false);

    useEffect(() => {
        setSelectedPage(item.page ?? firstArtifactPage);
        setImageFailed(false);
    }, [item.id, item.page, firstArtifactPage]);

    const panelState = extractionProvenancePanelState(
        Boolean(item.extraction_id),
        provenance !== null,
        provenanceLoading,
    );
    if (panelState !== 'present') {
        const message =
            panelState === 'manual'
                ? 'Manual or unlinked row — no extraction provenance or page evidence is persisted.'
                : panelState === 'loading'
                  ? 'Loading extraction provenance and page evidence…'
                  : 'Extraction-linked row — extraction provenance was not returned; evidence is unavailable rather than manual.';
        return (
            <section className="border-t border-slate-200 pt-4 dark:border-slate-800">
                <h3 className="text-xs font-semibold tracking-wide text-slate-500 uppercase dark:text-slate-400">
                    Extraction evidence
                </h3>
                <p
                    role={panelState === 'loading' ? 'status' : undefined}
                    className="mt-3 rounded-lg border border-slate-200 bg-slate-50 px-3 py-2 text-sm text-slate-600 dark:border-slate-800 dark:bg-slate-950/50 dark:text-slate-300"
                >
                    {message}
                </p>
            </section>
        );
    }
    if (!provenance) return null;

    const bboxEvidence = normalizedBBoxEvidence(item.bbox);
    const flags = extractionLineFlags(item.raw_payload);
    const confidence = numericConfidence(item.confidence);
    const confidenceLabel = confidence === null ? 'Not returned' : confidence.toFixed(3);
    const selectedArtifact = pageArtifacts.find((artifact) => artifact.page_index === selectedPage) ?? null;
    const selectedIsItemPage = item.page !== null && selectedPage === item.page;
    const reviewReasons = latestReviewReasons(events);
    const evidence = provenance.evidence;
    const coordinateTruthful =
        hasFinalNormalizedPageContract(evidence?.evidence_normalization) &&
        provenance.envelope.semantic_input_mode === 'rendered_png';
    const artifactContractTruthful = hasRenderedPngPageContract(selectedArtifact?.normalized_transform);
    const overlayTruthful = coordinateTruthful && artifactContractTruthful;

    return (
        <section className="border-t border-slate-200 pt-4 dark:border-slate-800">
            <div className="flex flex-wrap items-center gap-2">
                <ScanSearch className="h-4 w-4 text-[#2a9d8f]" />
                <h3 className="text-xs font-semibold tracking-wide text-slate-500 uppercase dark:text-slate-400">
                    Extraction evidence and provenance
                </h3>
            </div>

            <div className="mt-3 space-y-4">
                <dl className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
                    {provenanceFact('Extraction ID', provenance.extraction_id, true)}
                    {provenanceFact('Extraction row status', provenance.extraction_row?.status)}
                    {provenanceFact('Extraction source', provenance.extraction_row?.source)}
                    {provenanceFact('Evidence state', stateLabel(provenance.evidence_state))}
                    {provenanceFact(
                        'Extraction created',
                        provenance.extraction_row ? formatDateTime(provenance.extraction_row.created_at) : null,
                    )}
                    {provenanceFact('Semantic input mode', provenance.envelope.semantic_input_mode)}
                    {provenanceFact('Canonical envelope model', provenance.envelope.model_version)}
                    {provenanceFact('Extraction row model (bridged)', evidence?.extraction_row_model)}
                    {provenanceFact('Extraction result model', evidence?.model)}
                    {provenanceFact('Rendered page models', extractionPageModelClaims(evidence?.pages))}
                    {provenanceFact('Canonical envelope prompt', provenance.envelope.prompt_version)}
                    {provenanceFact('Extraction row prompt (bridged)', evidence?.extraction_row_prompt_version)}
                    {provenanceFact('Extraction result prompt', evidence?.prompt_version)}
                    {provenanceFact('Text normalization', provenance.envelope.normalization_version)}
                    {provenanceFact('Extraction bridge', provenance.envelope.extraction_version)}
                    {provenanceFact('Parser version', provenance.envelope.parser_version)}
                    {provenanceFact(
                        'Extraction page',
                        item.page === null ? null : `${artifactPageLabel(item.page)} · index ${item.page}`,
                    )}
                    {provenanceFact('Row confidence', confidenceLabel)}
                    <Field label="Row evidence quality">
                        <div className="flex flex-wrap gap-1.5">
                            {confidence !== null && confidence < 0.5 && (
                                <span className="rounded-md border border-amber-200 bg-amber-50 px-1.5 py-0.5 text-[10px] font-semibold text-amber-800 dark:border-amber-900/70 dark:bg-amber-950/40 dark:text-amber-200">
                                    low confidence
                                </span>
                            )}
                            {bboxEvidence.status !== 'valid' && (
                                <span className="rounded-md border border-rose-200 bg-rose-50 px-1.5 py-0.5 text-[10px] font-semibold text-rose-800 dark:border-rose-900/70 dark:bg-rose-950/40 dark:text-rose-200">
                                    {bboxEvidence.status === 'missing' ? 'missing bbox' : 'invalid bbox'}
                                </span>
                            )}
                            {flags.map((flag) => (
                                <span
                                    key={flag}
                                    className="rounded-md border border-amber-200 bg-amber-50 px-1.5 py-0.5 text-[10px] font-semibold text-amber-800 dark:border-amber-900/70 dark:bg-amber-950/40 dark:text-amber-200"
                                >
                                    {flag}
                                </span>
                            ))}
                            {confidence !== null &&
                                confidence >= 0.5 &&
                                bboxEvidence.status === 'valid' &&
                                flags.length === 0 && (
                                    <span className="rounded-md border border-emerald-200 bg-emerald-50 px-1.5 py-0.5 text-[10px] font-semibold text-emerald-800 dark:border-emerald-900/70 dark:bg-emerald-950/40 dark:text-emerald-200">
                                        no row confidence/bbox/flag issues
                                    </span>
                                )}
                        </div>
                    </Field>
                </dl>

                <EvidenceQuality provenance={provenance} reviewReasons={reviewReasons} />

                <div className="rounded-xl border border-slate-200 bg-slate-50 p-3 dark:border-slate-800 dark:bg-slate-950/50">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                        <div>
                            <h4 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                                Normalized rendered page evidence
                            </h4>
                            <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
                                Overlay coordinates use the immutable normalized 0–1000 page contract. Read-only audit
                                evidence; approval remains explicit elsewhere.
                            </p>
                        </div>
                        {coordinateTruthful ? (
                            <span className="rounded-md border border-emerald-200 bg-emerald-50 px-2 py-1 text-[11px] font-semibold text-emerald-800 dark:border-emerald-900/70 dark:bg-emerald-950/40 dark:text-emerald-200">
                                rendered_png · final_normalized_page_1000 · v1
                            </span>
                        ) : (
                            <span className="rounded-md border border-amber-200 bg-amber-50 px-2 py-1 text-[11px] font-semibold text-amber-800 dark:border-amber-900/70 dark:bg-amber-950/40 dark:text-amber-200">
                                coordinate/input provenance incomplete
                            </span>
                        )}
                    </div>

                    {pageArtifacts.length > 1 && (
                        <div className="mt-3 flex flex-wrap gap-2" aria-label="Rendered extraction pages">
                            {pageArtifacts.map((artifact) => {
                                const page = artifact.page_index ?? 0;
                                const selected = selectedPage === page;
                                return (
                                    <button
                                        key={artifact.id}
                                        type="button"
                                        aria-pressed={selected}
                                        onClick={() => {
                                            setSelectedPage(page);
                                            setImageFailed(false);
                                        }}
                                        className={`min-h-9 rounded-md border px-2.5 py-1.5 text-xs font-semibold focus:ring-2 focus:ring-[#2a9d8f] focus:outline-none ${
                                            selected
                                                ? 'border-[#2a9d8f] bg-[#2a9d8f]/10 text-[#1f766c] dark:text-teal-200'
                                                : 'border-slate-300 text-slate-700 hover:bg-slate-100 dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-800'
                                        }`}
                                    >
                                        {artifactPageLabel(page)}
                                        <span className="ml-1 font-mono text-[10px] opacity-75">index {page}</span>
                                    </button>
                                );
                            })}
                        </div>
                    )}

                    <div className="mt-3 overflow-hidden rounded-lg border border-slate-200 bg-white dark:border-slate-800 dark:bg-slate-900">
                        {!selectedArtifact ? (
                            <div className="flex items-center gap-2 p-4 text-sm text-amber-800 dark:text-amber-200">
                                <AlertTriangle className="h-4 w-4 shrink-0" />
                                Missing rendered page artifact for extraction page{' '}
                                {selectedPage === null
                                    ? 'unavailable'
                                    : `${artifactPageLabel(selectedPage)} (index ${selectedPage})`}
                                .
                            </div>
                        ) : selectedArtifact.retention_state === 'purged' ? (
                            <div className="flex items-center gap-2 p-4 text-sm text-rose-800 dark:text-rose-200">
                                <ImageOff className="h-4 w-4 shrink-0" />
                                Rendered page evidence was purged; overlay cannot be reconstructed.
                            </div>
                        ) : imageFailed ? (
                            <div className="flex items-center gap-2 p-4 text-sm text-rose-800 dark:text-rose-200">
                                <ImageOff className="h-4 w-4 shrink-0" />
                                Rendered page bytes are unreadable or are not a valid image; no overlay is shown.
                            </div>
                        ) : (
                            <div className="relative w-full">
                                <img
                                    src={workspacePath(slug, `/ingestion/artifacts/${selectedArtifact.id}/bytes`)}
                                    alt={`Rendered extraction ${artifactPageLabel(selectedArtifact.page_index ?? 0)}`}
                                    className="block h-auto w-full"
                                    onError={() => setImageFailed(true)}
                                />
                                {selectedIsItemPage && overlayTruthful && bboxEvidence.status === 'valid' && (
                                    <div className="pointer-events-none absolute inset-0" aria-hidden="true">
                                        <div
                                            className="absolute rounded-sm border-2 border-cyan-500 bg-cyan-400/15 shadow-[0_0_0_1px_rgba(8,145,178,0.45)]"
                                            style={bboxOverlayStyle(bboxEvidence.bbox)}
                                        />
                                    </div>
                                )}
                            </div>
                        )}
                    </div>

                    <div className="mt-3 space-y-1 text-xs text-slate-600 dark:text-slate-300">
                        {!selectedIsItemPage && item.page !== null && (
                            <p className="flex items-start gap-1.5">
                                <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0 text-amber-600" />
                                This row’s bbox belongs to {artifactPageLabel(item.page)} (extraction index {item.page}
                                ); no overlay is drawn on the selected page.
                            </p>
                        )}
                        {selectedArtifact && !artifactContractTruthful && (
                            <p className="text-rose-700 dark:text-rose-300">
                                Invalid or incomplete rendered-page coordinate/input provenance; no overlay is drawn for
                                this artifact.
                            </p>
                        )}
                        {bboxEvidence.status === 'missing' && (
                            <p className="text-amber-700 dark:text-amber-300">
                                Missing bbox evidence: the extraction row has no persisted line bounding box.
                            </p>
                        )}
                        {bboxEvidence.status === 'invalid' && (
                            <p className="text-rose-700 dark:text-rose-300">
                                Invalid bbox evidence: {bboxEvidence.reason}
                            </p>
                        )}
                        {selectedArtifact && (
                            <p className="wrap-anywhere">
                                Artifact <span className="font-mono">{shortHash(selectedArtifact.sha256, 12)}</span> ·{' '}
                                {selectedArtifact.content_type} · {formatBytes(selectedArtifact.byte_size)} · created{' '}
                                {formatDateTime(selectedArtifact.created_at)}
                            </p>
                        )}
                    </div>
                </div>

                {evidence?.pages && evidence.pages.length > 0 && (
                    <div>
                        <h4 className="text-xs font-semibold tracking-wide text-slate-500 uppercase dark:text-slate-400">
                            Extraction page audit metadata
                        </h4>
                        <div className="mt-2 overflow-x-auto rounded-lg border border-slate-200 dark:border-slate-800">
                            <table className="min-w-full divide-y divide-slate-100 text-xs dark:divide-slate-800">
                                <thead className="bg-slate-50 dark:bg-slate-950/70">
                                    <tr>
                                        <th className="px-2 py-2 text-left font-semibold">Page</th>
                                        <th className="px-2 py-2 text-left font-semibold">Status</th>
                                        <th className="px-2 py-2 text-left font-semibold">Dimensions</th>
                                        <th className="px-2 py-2 text-left font-semibold">PNG hash</th>
                                        <th className="px-2 py-2 text-left font-semibold">Model</th>
                                    </tr>
                                </thead>
                                <tbody className="divide-y divide-slate-100 dark:divide-slate-800">
                                    {evidence.pages.map((page, index) => (
                                        <tr key={page.page_index ?? index}>
                                            <td className="px-2 py-2 whitespace-nowrap">
                                                {page.page_index === undefined ? (
                                                    <EmptyValue />
                                                ) : (
                                                    artifactPageLabel(page.page_index)
                                                )}
                                                {page.page_index !== undefined && (
                                                    <span className="ml-1 font-mono text-[10px] text-slate-500">
                                                        index {page.page_index}
                                                    </span>
                                                )}
                                            </td>
                                            <td className="px-2 py-2">{page.status ?? <EmptyValue />}</td>
                                            <td className="px-2 py-2 whitespace-nowrap">
                                                {page.width && page.height ? (
                                                    `${page.width}×${page.height}`
                                                ) : (
                                                    <EmptyValue />
                                                )}
                                            </td>
                                            <td className="px-2 py-2 font-mono">{shortHash(page.png_sha256, 12)}</td>
                                            <td className="px-2 py-2">{page.model ?? <EmptyValue />}</td>
                                        </tr>
                                    ))}
                                </tbody>
                            </table>
                        </div>
                    </div>
                )}
            </div>
        </section>
    );
}

export function ExtractionRowBadges({ item }: { item: IngestionItem }) {
    if (!item.extraction_id) return null;
    const bboxEvidence = normalizedBBoxEvidence(item.bbox);
    const flags = extractionLineFlags(item.raw_payload);
    const confidence = numericConfidence(item.confidence);
    return (
        <div className="mt-1 flex flex-wrap gap-1" aria-label="Extraction evidence summary">
            <span className="rounded border border-cyan-200 bg-cyan-50 px-1 py-0.5 text-[9px] font-semibold text-cyan-800 dark:border-cyan-900/70 dark:bg-cyan-950/40 dark:text-cyan-200">
                extraction{item.page !== null ? ` p${(item.page ?? 0) + 1}` : ''}
            </span>
            {confidence !== null && (
                <span
                    className={`rounded border px-1 py-0.5 text-[9px] font-semibold ${
                        confidence < 0.5
                            ? 'border-amber-200 bg-amber-50 text-amber-800 dark:border-amber-900/70 dark:bg-amber-950/40 dark:text-amber-200'
                            : 'border-emerald-200 bg-emerald-50 text-emerald-800 dark:border-emerald-900/70 dark:bg-emerald-950/40 dark:text-emerald-200'
                    }`}
                >
                    conf {confidence.toFixed(2)}
                </span>
            )}
            {bboxEvidence.status !== 'valid' && (
                <span className="rounded border border-rose-200 bg-rose-50 px-1 py-0.5 text-[9px] font-semibold text-rose-800 dark:border-rose-900/70 dark:bg-rose-950/40 dark:text-rose-200">
                    {bboxEvidence.status === 'missing' ? 'bbox missing' : 'bbox invalid'}
                </span>
            )}
            {flags.length > 0 && (
                <span className="rounded border border-amber-200 bg-amber-50 px-1 py-0.5 text-[9px] font-semibold text-amber-800 dark:border-amber-900/70 dark:bg-amber-950/40 dark:text-amber-200">
                    {flags.length} flag{flags.length === 1 ? '' : 's'}
                </span>
            )}
        </div>
    );
}
