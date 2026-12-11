import { Head, Link, usePage } from '@inertiajs/react';
import {
    AlertTriangle,
    CheckCircle2,
    Clock3,
    FileSearch,
    Fingerprint,
    History,
    Inbox,
    Info,
    ListChecks,
    Loader2,
    RefreshCw,
    ShieldAlert,
    Tag,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { fetchWorkspaceJson, postWorkspaceJson } from '@/components/review/api';
import { ErrorPanel, Field, JsonDetails, shortHash, stateLabel } from '@/components/review/ingestionUi';
import { AppLayout } from '@/layouts/AppLayout';
import { formatMoney } from '@/lib/money';
import type {
    JsonValue,
    Proposal,
    ProposalAccount,
    ProposalActionFamily,
    ProposalActor,
    ProposalApprovalOutcome,
    ProposalApprovalResponse,
    ProposalDetailItem,
    ProposalDetailResponse,
    ProposalItemSummary,
    ProposalListResponse,
    ProposalParty,
    RejectProposalResponse,
    ProposalRuleGenerationBatchSummary,
    ProposalRuleProvenance,
    SharedProps,
} from '@/types/books';

interface ReviewApprovalsProps {
    can_approve?: boolean;
    [key: string]: unknown;
}

const SUPPORTED_LOW_RISK_FAMILIES = new Set<ProposalActionFamily>([
    'assign_category',
    'assign_party',
    'add_tag',
    'route_review',
]);

const FAMILY_LABELS: Record<string, { singular: string; plural: string; heading: string }> = {
    assign_category: {
        singular: 'category assignment',
        plural: 'category assignments',
        heading: 'Category assignments',
    },
    assign_party: { singular: 'party assignment', plural: 'party assignments', heading: 'Party assignments' },
    add_tag: { singular: 'tag addition', plural: 'tag additions', heading: 'Tag additions' },
    route_review: { singular: 'review routing change', plural: 'review routing changes', heading: 'Review routing' },
};

function settle<T>(promise: Promise<T>): Promise<PromiseSettledResult<T>> {
    return promise.then(
        (value) => ({ status: 'fulfilled' as const, value }),
        (reason) => ({ status: 'rejected' as const, reason }),
    );
}

function errorMessage(error: unknown): string {
    return error instanceof Error ? error.message : String(error);
}

function newApprovalKey(): string {
    return `proposal-approval-${crypto.randomUUID()}`;
}

function familyCopy(family: string, count: number): string {
    const labels = FAMILY_LABELS[family];
    const noun =
        count === 1
            ? (labels?.singular ?? `${stateLabel(family)} effect`)
            : (labels?.plural ?? `${stateLabel(family)} effects`);
    return `${count} ${noun}`;
}

function approvalCopy(counts: Map<string, number>): string {
    const parts = [...counts.entries()]
        .filter(([, count]) => count > 0)
        .sort(([a], [b]) => a.localeCompare(b))
        .map(([family, count]) => familyCopy(family, count));
    return parts.length > 0 ? `Approve ${parts.join(' and ')}` : 'Approve 0 effects';
}

function unselectedRowsCopy(count: number): string {
    return `${count} unselected ${count === 1 ? 'row' : 'rows'}`;
}

function proposalStatusClasses(status: string): string {
    if (status === 'applied') {
        return 'border-emerald-200 bg-emerald-50 text-emerald-800 dark:border-emerald-900/70 dark:bg-emerald-950/40 dark:text-emerald-200';
    }
    if (status === 'failed' || status === 'stale' || status === 'rejected') {
        return 'border-rose-200 bg-rose-50 text-rose-800 dark:border-rose-900/70 dark:bg-rose-950/40 dark:text-rose-200';
    }
    if (status === 'partially_applied' || status === 'applying' || status === 'approved' || status === 'expired') {
        return 'border-amber-200 bg-amber-50 text-amber-800 dark:border-amber-900/70 dark:bg-amber-950/40 dark:text-amber-200';
    }
    return 'border-sky-200 bg-sky-50 text-sky-800 dark:border-sky-900/70 dark:bg-sky-950/40 dark:text-sky-200';
}

function ProposalStatusBadge({ status }: { status: string }) {
    return (
        <span
            className={`inline-flex max-w-full items-center rounded-md border px-2 py-0.5 text-[11px] font-semibold whitespace-nowrap ${proposalStatusClasses(status)}`}
        >
            {stateLabel(status)}
        </span>
    );
}

function OutcomeBadge({ outcome, reason }: { outcome: string | null; reason?: string | null }) {
    if (!outcome) return null;
    const danger = outcome === 'validation_failed' || outcome === 'failed_internal' || outcome === 'stale';
    const neutral =
        outcome === 'not_selected' || outcome === 'expired' || outcome === 'cancelled' || outcome === 'superseded';
    const classes = danger
        ? 'border-rose-200 bg-rose-50 text-rose-800 dark:border-rose-900/70 dark:bg-rose-950/40 dark:text-rose-200'
        : neutral
          ? 'border-slate-200 bg-slate-50 text-slate-700 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300'
          : 'border-emerald-200 bg-emerald-50 text-emerald-800 dark:border-emerald-900/70 dark:bg-emerald-950/40 dark:text-emerald-200';
    return (
        <span
            className={`inline-flex max-w-full rounded-md border px-1.5 py-0.5 text-[10px] font-semibold whitespace-nowrap ${classes}`}
            title={reason ?? outcome}
        >
            {outcome}
        </span>
    );
}

function expiryState(proposal: Proposal): { expired: boolean; label: string } {
    if (!proposal.expires_at) return { expired: false, label: 'No expiry disclosed' };
    const expiry = new Date(proposal.expires_at);
    if (Number.isNaN(expiry.getTime())) return { expired: false, label: 'Expiry unavailable' };
    const diffMs = expiry.getTime() - Date.now();
    const minutes = Math.max(0, Math.ceil(diffMs / 60000));
    if (diffMs <= 0) {
        return { expired: true, label: `Expired ${expiry.toLocaleString()}` };
    }
    return { expired: false, label: `Expires in ${minutes} min` };
}

function textValue(value: JsonValue | undefined): string | null {
    return typeof value === 'string' && value.trim() ? value : null;
}

function tagsValue(value: JsonValue | undefined): string[] {
    return Array.isArray(value) ? value.filter((tag): tag is string => typeof tag === 'string') : [];
}

function accountLabel(accountId: string | null | undefined, accounts: ProposalAccount[]): string {
    if (!accountId) return '(none)';
    const account = accounts.find((candidate) => candidate.id === accountId);
    if (!account) return `Unavailable account ${shortHash(accountId, 8)}`;
    return `${account.account_number ? `${account.account_number} · ` : ''}${account.name}${account.is_active ? '' : ' (inactive)'}`;
}

function partyLabel(partyId: string | null | undefined, parties: ProposalParty[]): string {
    if (!partyId) return '(none)';
    const party = parties.find((candidate) => candidate.id === partyId);
    if (!party) return `Unavailable party ${shortHash(partyId, 8)}`;
    return `${party.name}${party.is_active ? '' : ' (inactive)'}`;
}

function exactDiff(
    item: ProposalDetailItem,
    accounts: ProposalAccount[],
    parties: ProposalParty[],
): { label: string; before: string; after: string } {
    const assignment = item.base_state?.staging_assignment;
    const missingBase = 'Frozen base unavailable';
    if (item.action_family === 'assign_category') {
        return {
            label: 'Category',
            before: item.base_state ? accountLabel(assignment?.assigned_account_id, accounts) : missingBase,
            after: accountLabel(textValue(item.effect.target_account_id), accounts),
        };
    }
    if (item.action_family === 'assign_party') {
        return {
            label: 'Party',
            before: item.base_state ? partyLabel(assignment?.assigned_party_id, parties) : missingBase,
            after: partyLabel(textValue(item.effect.target_party_id), parties),
        };
    }
    if (item.action_family === 'add_tag') {
        const beforeTags = [...(assignment?.tags ?? [])].sort((a, b) => a.localeCompare(b));
        const union = [...new Set([...beforeTags, ...tagsValue(item.effect.tags)])].sort((a, b) => a.localeCompare(b));
        return {
            label: 'Tags',
            before: item.base_state ? (beforeTags.length ? beforeTags.join(', ') : '(none)') : missingBase,
            after: union.length ? union.join(', ') : '(none)',
        };
    }
    if (item.action_family === 'route_review') {
        return {
            label: 'Review state',
            before: item.base_state?.review_state ? stateLabel(item.base_state.review_state) : missingBase,
            after: stateLabel(textValue(item.effect.target_review_state) ?? 'unavailable'),
        };
    }
    return {
        label: 'Unsupported effect',
        before: 'Not available in this release',
        after: 'Not approvable here',
    };
}

function actorLabel(actorType: string, actorUserId: number | null, actors: ProposalActor[]): string {
    if (actorType === 'user' && actorUserId !== null) {
        const actor = actors.find((candidate) => candidate.id === actorUserId);
        return actor ? `${actor.name} (${actor.email})` : `User #${actorUserId}`;
    }
    return stateLabel(actorType);
}

function rowDisabledReason(
    item: ProposalDetailItem,
    proposal: Proposal,
    canApprove: boolean,
    expired: boolean,
): string | null {
    if (!SUPPORTED_LOW_RISK_FAMILIES.has(item.action_family)) {
        return 'Unsupported high-risk or reserved effect family in this release';
    }
    if (!canApprove) return 'Current workspace role cannot approve proposals';
    if (proposal.status !== 'pending_review') return `Proposal is ${stateLabel(proposal.status)}`;
    if (expired) return 'Proposal expired';
    if (item.outcome_status) return `Outcome already recorded: ${item.outcome_status}`;
    if (item.open_status !== 'pending_review') return `Open state is ${stateLabel(item.open_status)}`;
    if (item.ingestion_state !== 'normalized') return `Ingestion state is ${stateLabel(item.ingestion_state)}`;
    return null;
}

function sourceLabel(item: ProposalDetailItem): string {
    const filename = item.envelope_filename ? ` · ${item.envelope_filename}` : '';
    return `${stateLabel(item.envelope_source_channel)} row ${item.row_index + 1}${filename}`;
}

function ProvenanceFact({ label, value }: { label: string; value: string }) {
    return (
        <div className="min-w-0">
            <dt className="text-[10px] font-semibold tracking-wide text-slate-500 uppercase dark:text-slate-400">
                {label}
            </dt>
            <dd className="mt-0.5 text-xs wrap-anywhere text-slate-800 dark:text-slate-200">{value}</dd>
        </div>
    );
}

function RuleProvenancePanel({
    links,
    batch,
    outcome,
}: {
    links: ProposalRuleProvenance[];
    batch: ProposalRuleGenerationBatchSummary | null;
    outcome: string | null;
}) {
    if (links.length === 0) {
        return (
            <div className="mt-2 rounded-lg border border-dashed border-slate-300 bg-slate-50 px-2.5 py-2 dark:border-slate-700 dark:bg-slate-950/50">
                <p className="flex items-center gap-1.5 text-xs font-semibold text-slate-700 dark:text-slate-300">
                    <Fingerprint className="h-3.5 w-3.5" /> Manual or unlinked — no rule provenance
                </p>
                <p className="mt-1 text-xs text-slate-600 dark:text-slate-400">
                    This exact effect was not linked to a persisted business-rule generation chain.
                </p>
            </div>
        );
    }

    return (
        <div className="mt-2 overflow-hidden rounded-lg border border-sky-200 bg-sky-50/70 dark:border-sky-900/70 dark:bg-sky-950/20">
            <div className="flex flex-wrap items-center gap-2 px-2.5 py-2">
                <p className="flex items-center gap-1.5 text-xs font-bold text-sky-950 dark:text-sky-100">
                    <Fingerprint className="h-3.5 w-3.5" /> Rule-generated provenance
                </p>
                <span className="rounded-md border border-sky-300 bg-white px-1.5 py-0.5 text-[10px] font-semibold text-sky-800 dark:border-sky-800 dark:bg-sky-950/60 dark:text-sky-200">
                    explicit approval required
                </span>
                {batch ? (
                    <span className="text-[10px] wrap-anywhere text-sky-800 dark:text-sky-200">
                        generation batch {shortHash(batch.id, 8)} · fingerprint{' '}
                        {shortHash(batch.generation_fingerprint_sha256, 12)}
                    </span>
                ) : (
                    <span className="text-[10px] text-sky-800 dark:text-sky-200">generation batch unavailable</span>
                )}
            </div>
            <div className="divide-y divide-sky-200/80 dark:divide-sky-900/60">
                {links.map((link) => {
                    const ruleLabel = link.rule_name ?? link.rule_source ?? `Rule ${shortHash(link.rule_id, 8)}`;
                    const applicationCopy = link.rule_effect_application_id
                        ? `Rule application ${shortHash(link.rule_effect_application_id, 8)} · proposal application ${shortHash(link.proposal_effect_application_id, 8)} · ${link.application_created_at ? new Date(link.application_created_at).toLocaleString() : 'time unavailable'}`
                        : outcome
                          ? `No persisted rule-effect application row is disclosed for outcome ${outcome}.`
                          : 'No rule-effect application yet; this row remains staged until explicit approval.';
                    return (
                        <div key={link.rule_proposal_item_id} className="px-2.5 py-2">
                            <div className="flex flex-wrap items-center gap-1.5">
                                <span className="text-xs font-semibold wrap-anywhere text-slate-950 dark:text-white">
                                    {ruleLabel}
                                </span>
                                <span className="rounded-md border border-slate-300 bg-white px-1.5 py-0.5 text-[10px] font-semibold text-slate-700 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300">
                                    rule {stateLabel(link.rule_status)} · {stateLabel(link.rule_origin)}
                                </span>
                                <span className="rounded-md border border-emerald-300 bg-emerald-50 px-1.5 py-0.5 text-[10px] font-semibold text-emerald-800 dark:border-emerald-800 dark:bg-emerald-950/50 dark:text-emerald-200">
                                    evaluation {link.evaluation_outcome}
                                </span>
                            </div>
                            <dl className="mt-2 grid min-w-0 gap-2 sm:grid-cols-2 xl:grid-cols-4">
                                <ProvenanceFact
                                    label="Immutable rule version"
                                    value={`v${link.rule_version_number} · ${shortHash(link.rule_canonical_sha256, 12)}`}
                                />
                                <ProvenanceFact
                                    label="Production evaluation"
                                    value={`${shortHash(link.rule_evaluation_id, 8)} · input ${shortHash(link.evaluation_input_sha256, 12)}`}
                                />
                                <ProvenanceFact
                                    label="Rule proposal link"
                                    value={`${shortHash(link.rule_proposal_item_id, 8)} · hash ${shortHash(link.canonical_provenance_sha256, 12)}`}
                                />
                                <ProvenanceFact label="Application chain" value={applicationCopy} />
                            </dl>
                        </div>
                    );
                })}
            </div>
        </div>
    );
}

export default function ReviewApprovals({ can_approve: canApprove = false }: ReviewApprovalsProps) {
    const { workspace } = usePage<SharedProps>().props;
    const slug = workspace?.slug ?? '';

    const [proposals, setProposals] = useState<Proposal[] | null>(null);
    const [summaries, setSummaries] = useState<ProposalItemSummary[]>([]);
    const [listError, setListError] = useState<string | null>(null);
    const [loadingList, setLoadingList] = useState(true);
    const [refreshing, setRefreshing] = useState(false);
    const [selectedProposalId, setSelectedProposalId] = useState<string | null>(null);
    const [detail, setDetail] = useState<ProposalDetailResponse | null>(null);
    const [detailError, setDetailError] = useState<string | null>(null);
    const [detailLoading, setDetailLoading] = useState(false);
    const [selectedIds, setSelectedIds] = useState<Set<string>>(new Set());
    const [confirming, setConfirming] = useState(false);
    const [approving, setApproving] = useState(false);
    const [approvalOutcome, setApprovalOutcome] = useState<ProposalApprovalOutcome | null>(null);
    const [approvalError, setApprovalError] = useState<string | null>(null);
    const [approvalKey, setApprovalKey] = useState(newApprovalKey);
    const [rejectConfirming, setRejectConfirming] = useState(false);
    const [rejecting, setRejecting] = useState(false);
    const [rejectReason, setRejectReason] = useState('');
    const [rejectOutcome, setRejectOutcome] = useState<RejectProposalResponse['outcome'] | null>(null);
    const [rejectError, setRejectError] = useState<string | null>(null);
    const [rejectKey, setRejectKey] = useState(() => `proposal-rejection-${crypto.randomUUID()}`);
    const listSequenceRef = useRef(0);
    const detailSequenceRef = useRef(0);

    const loadList = useCallback(
        async (initial = false) => {
            if (!slug) return;
            const sequence = ++listSequenceRef.current;
            if (initial) setLoadingList(true);
            setRefreshing(true);
            setListError(null);
            const result = await settle(fetchWorkspaceJson<ProposalListResponse>(slug, '/proposals?limit=100'));
            if (sequence !== listSequenceRef.current) return;
            if (result.status === 'fulfilled') {
                setProposals(result.value.proposals);
                setSummaries(result.value.item_summaries);
            } else {
                setProposals([]);
                setSummaries([]);
                setListError(errorMessage(result.reason));
            }
            setLoadingList(false);
            setRefreshing(false);
        },
        [slug],
    );

    const loadDetail = useCallback(
        async (proposalId: string) => {
            if (!slug) return;
            const sequence = ++detailSequenceRef.current;
            setDetailLoading(true);
            setDetailError(null);
            const result = await settle(
                fetchWorkspaceJson<ProposalDetailResponse>(slug, `/proposals/${encodeURIComponent(proposalId)}`),
            );
            if (sequence !== detailSequenceRef.current) return;
            if (result.status === 'fulfilled') {
                setDetail(result.value);
                const validIds = new Set(result.value.items.map((item) => item.proposal_item_id));
                setSelectedIds((current) => new Set([...current].filter((id) => validIds.has(id))));
            } else {
                setDetail(null);
                setDetailError(errorMessage(result.reason));
                setSelectedIds(new Set());
            }
            setDetailLoading(false);
        },
        [slug],
    );

    useEffect(() => {
        void loadList(true);
    }, [loadList]);

    useEffect(() => {
        if (!proposals || proposals.length === 0) {
            setSelectedProposalId(null);
            return;
        }
        if (selectedProposalId && proposals.some((proposal) => proposal.id === selectedProposalId)) return;
        const preferred = proposals.find((proposal) => proposal.status === 'pending_review') ?? proposals[0];
        setSelectedProposalId(preferred.id);
    }, [proposals, selectedProposalId]);

    useEffect(() => {
        if (!selectedProposalId) {
            setDetail(null);
            return;
        }
        setSelectedIds(new Set());
        setConfirming(false);
        setApprovalOutcome(null);
        setApprovalError(null);
        setApprovalKey(newApprovalKey());
        setRejectConfirming(false);
        setRejecting(false);
        setRejectReason('');
        setRejectOutcome(null);
        setRejectError(null);
        setRejectKey(`proposal-rejection-${crypto.randomUUID()}`);
        void loadDetail(selectedProposalId);
    }, [loadDetail, selectedProposalId]);

    useEffect(() => {
        if (!selectedProposalId || !detail) return;
        if (detail.proposal.status !== 'applying' && detail.proposal.status !== 'approved') return;
        const timer = window.setInterval(() => void loadDetail(selectedProposalId), 2500);
        return () => window.clearInterval(timer);
    }, [detail, loadDetail, selectedProposalId]);

    const summaryByProposal = useMemo(
        () => new Map(summaries.map((summary) => [summary.proposal_id, summary])),
        [summaries],
    );
    const proposal = detail?.proposal ?? null;
    const expiry = proposal ? expiryState(proposal) : { expired: false, label: 'No proposal selected' };
    const accounts = detail?.accounts ?? [];
    const parties = detail?.parties ?? [];
    const actors = detail?.actors ?? [];

    const rows = detail?.items ?? [];
    const ruleProvenanceByItem = useMemo(() => {
        const map = new Map<string, ProposalRuleProvenance[]>();
        for (const link of detail?.rule_provenance ?? []) {
            const existing = map.get(link.proposal_item_id) ?? [];
            existing.push(link);
            map.set(link.proposal_item_id, existing);
        }
        return map;
    }, [detail?.rule_provenance]);
    const ruleProvenanceByApplication = useMemo(() => {
        const map = new Map<string, ProposalRuleProvenance[]>();
        for (const link of detail?.rule_provenance ?? []) {
            if (!link.proposal_effect_application_id) continue;
            const existing = map.get(link.proposal_effect_application_id) ?? [];
            existing.push(link);
            map.set(link.proposal_effect_application_id, existing);
        }
        return map;
    }, [detail?.rule_provenance]);
    const eligibleRows = useMemo(() => {
        if (!proposal) return [];
        return rows.filter((item) => rowDisabledReason(item, proposal, canApprove, expiry.expired) === null);
    }, [canApprove, expiry.expired, proposal, rows]);
    const selectedRows = useMemo(
        () => rows.filter((item) => selectedIds.has(item.proposal_item_id)),
        [rows, selectedIds],
    );
    const selectedCounts = useMemo(() => {
        const counts = new Map<string, number>();
        for (const row of selectedRows) counts.set(row.action_family, (counts.get(row.action_family) ?? 0) + 1);
        return counts;
    }, [selectedRows]);
    const approvalLabel = approvalCopy(selectedCounts);
    const unselectedPendingCount =
        proposal?.status === 'pending_review' ? Math.max(0, rows.length - selectedRows.length) : 0;

    const toggleRow = (item: ProposalDetailItem) => {
        if (!proposal || rowDisabledReason(item, proposal, canApprove, expiry.expired)) return;
        setApprovalOutcome(null);
        setApprovalError(null);
        setSelectedIds((current) => {
            const next = new Set(current);
            if (next.has(item.proposal_item_id)) next.delete(item.proposal_item_id);
            else next.add(item.proposal_item_id);
            return next;
        });
    };

    const selectEligible = () => {
        setApprovalOutcome(null);
        setApprovalError(null);
        setSelectedIds(new Set(eligibleRows.map((item) => item.proposal_item_id)));
    };

    const clearSelection = () => {
        setApprovalOutcome(null);
        setApprovalError(null);
        setSelectedIds(new Set());
    };

    const approveSelection = async () => {
        if (!slug || !proposal || !detail?.payload_version || approving || selectedRows.length === 0) return;
        setApproving(true);
        setApprovalError(null);
        setApprovalOutcome(null);
        const selectedProposalItemIds = selectedRows.map((item) => item.proposal_item_id).sort();
        try {
            const response = await postWorkspaceJson<ProposalApprovalResponse>(
                slug,
                `/proposals/${encodeURIComponent(proposal.id)}/approve`,
                {
                    payload_version_id: detail.payload_version.id,
                    payload_sha256: detail.payload_version.payload_sha256,
                    base_state_sha256: detail.payload_version.base_state_sha256,
                    nonce: proposal.nonce,
                    selected_proposal_item_ids: selectedProposalItemIds,
                    idempotency_key: approvalKey,
                },
            );
            setApprovalOutcome(response.outcome);
            setConfirming(false);
            await Promise.all([loadDetail(proposal.id), loadList(false)]);
        } catch (error) {
            setApprovalError(errorMessage(error));
            await Promise.all([loadDetail(proposal.id), loadList(false)]);
        } finally {
            setApproving(false);
        }
    };

    const rejectProposal = async () => {
        if (!slug || !proposal || rejecting) return;
        setRejecting(true);
        setRejectError(null);
        setRejectOutcome(null);
        try {
            const response = await postWorkspaceJson<RejectProposalResponse>(
                slug,
                `/proposals/${encodeURIComponent(proposal.id)}/reject`,
                {
                    reason: rejectReason.trim() || null,
                    idempotency_key: rejectKey,
                },
            );
            setRejectOutcome(response.outcome);
            setRejectConfirming(false);
            setRejectKey(`proposal-rejection-${crypto.randomUUID()}`);
            await Promise.all([loadDetail(proposal.id), loadList(false)]);
        } catch (error) {
            setRejectError(errorMessage(error));
            await Promise.all([loadDetail(proposal.id), loadList(false)]);
        } finally {
            setRejecting(false);
        }
    };

    const refreshAll = () => {
        void loadList(false);
        if (selectedProposalId) void loadDetail(selectedProposalId);
    };

    return (
        <AppLayout>
            <Head title="Approval center" />
            <div className="mx-auto max-w-[1500px] px-4 py-5 pb-28 sm:px-6 lg:px-8">
                <header className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
                    <div className="min-w-0">
                        <h1 className="text-xl font-bold tracking-tight text-slate-950 dark:text-white">
                            Approval center
                        </h1>
                        <p className="mt-1 max-w-3xl text-sm leading-relaxed text-slate-600 dark:text-slate-400">
                            Review exact staged-row effects before approval. This release exposes only backend-supported
                            low-risk category, party, tag, and review-routing effects; it never posts journals or
                            finalizes reconciliations.
                        </p>
                    </div>
                    <button
                        type="button"
                        onClick={refreshAll}
                        disabled={refreshing || detailLoading}
                        className="inline-flex min-h-10 shrink-0 cursor-pointer items-center justify-center gap-2 rounded-md border border-slate-300 bg-white px-3 py-2 text-sm font-semibold text-slate-700 hover:bg-slate-50 focus:ring-2 focus:ring-[#2a9d8f] focus:outline-none disabled:cursor-not-allowed disabled:opacity-55 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200 dark:hover:bg-slate-800"
                    >
                        <RefreshCw className={`h-4 w-4 ${refreshing || detailLoading ? 'animate-spin' : ''}`} />
                        Refresh
                    </button>
                </header>

                {!canApprove && (
                    <div className="mt-4 rounded-xl border border-amber-200 bg-amber-50 px-3 py-3 dark:border-amber-900/70 dark:bg-amber-950/35">
                        <div className="flex gap-2">
                            <ShieldAlert className="mt-0.5 h-4 w-4 shrink-0 text-amber-700 dark:text-amber-300" />
                            <p className="text-sm text-amber-900 dark:text-amber-100">
                                Your current workspace role can inspect proposals but cannot approve them. Approval
                                requires the backend <span className="font-mono">can_post_journals</span> capability.
                            </p>
                        </div>
                    </div>
                )}

                {listError && (
                    <div className="mt-4">
                        <ErrorPanel title="Approval center could not load" message={listError} />
                    </div>
                )}

                <div className="mt-4 grid gap-4 lg:grid-cols-[360px_minmax(0,1fr)]">
                    <aside className="min-w-0 rounded-xl border border-slate-200 bg-white dark:border-slate-800 dark:bg-slate-900">
                        <div className="border-b border-slate-200 px-3 py-3 dark:border-slate-800">
                            <h2 className="flex items-center gap-2 text-sm font-bold text-slate-900 dark:text-white">
                                <ListChecks className="h-4 w-4" /> Proposals
                            </h2>
                            <p className="mt-1 text-xs text-slate-500 dark:text-slate-400">
                                Newest read window: up to 100 proposals. Select one for authoritative detail.
                            </p>
                        </div>
                        {loadingList ? (
                            <div className="space-y-2 p-3" aria-label="Loading proposals">
                                {[0, 1, 2].map((row) => (
                                    <div
                                        key={row}
                                        className="h-20 animate-pulse rounded-lg bg-slate-100 dark:bg-slate-800"
                                    />
                                ))}
                            </div>
                        ) : proposals && proposals.length > 0 ? (
                            <ul className="max-h-[720px] divide-y divide-slate-200 overflow-y-auto dark:divide-slate-800">
                                {proposals.map((candidate) => {
                                    const summary = summaryByProposal.get(candidate.id);
                                    const active = candidate.id === selectedProposalId;
                                    const candidateExpiry = expiryState(candidate);
                                    return (
                                        <li key={candidate.id}>
                                            <button
                                                type="button"
                                                onClick={() => setSelectedProposalId(candidate.id)}
                                                className={`flex min-h-20 w-full cursor-pointer flex-col gap-1.5 px-3 py-3 text-left transition-colors focus:ring-2 focus:ring-[#2a9d8f] focus:outline-none focus:ring-inset ${
                                                    active
                                                        ? 'bg-[#2a9d8f]/10 dark:bg-[#2a9d8f]/15'
                                                        : 'hover:bg-slate-50 dark:hover:bg-slate-800/60'
                                                }`}
                                                aria-current={active ? 'true' : undefined}
                                            >
                                                <span className="flex min-w-0 items-center justify-between gap-2">
                                                    <span className="truncate text-sm font-semibold text-slate-900 dark:text-white">
                                                        Proposal {shortHash(candidate.id, 8)}
                                                    </span>
                                                    <ProposalStatusBadge status={candidate.status} />
                                                </span>
                                                <span className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-slate-600 dark:text-slate-400">
                                                    <span>{summary?.item_count ?? 0} effects</span>
                                                    <span aria-hidden="true">·</span>
                                                    <span>
                                                        {summary?.action_families
                                                            ? summary.action_families
                                                                  .split(',')
                                                                  .map(stateLabel)
                                                                  .join(', ')
                                                            : 'No families'}
                                                    </span>
                                                </span>
                                                <span
                                                    className={`flex items-center gap-1 text-[11px] ${candidateExpiry.expired ? 'text-amber-700 dark:text-amber-300' : 'text-slate-500 dark:text-slate-400'}`}
                                                >
                                                    <Clock3 className="h-3 w-3" /> {candidateExpiry.label}
                                                </span>
                                            </button>
                                        </li>
                                    );
                                })}
                            </ul>
                        ) : (
                            <div className="px-4 py-8 text-center">
                                <Inbox className="mx-auto h-8 w-8 text-slate-400" />
                                <h3 className="mt-2 text-sm font-semibold text-slate-900 dark:text-white">
                                    No proposals yet
                                </h3>
                                <p className="mt-1 text-sm text-slate-600 dark:text-slate-400">
                                    Staged rows are still review-only until backend rule or ingestion proposal
                                    generation creates approval batches.
                                </p>
                                <Link
                                    href={`/w/${slug}/review/transactions`}
                                    className="mt-4 inline-flex min-h-10 items-center rounded-md border border-slate-300 px-3 text-sm font-semibold text-slate-700 hover:bg-slate-50 dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-800"
                                >
                                    Open transaction review
                                </Link>
                            </div>
                        )}
                    </aside>

                    <section
                        className="min-w-0 rounded-xl border border-slate-200 bg-white dark:border-slate-800 dark:bg-slate-900"
                        aria-busy={detailLoading}
                    >
                        {detailLoading && !detail ? (
                            <div className="space-y-3 p-4" aria-label="Loading proposal detail">
                                {[0, 1, 2, 3].map((row) => (
                                    <div
                                        key={row}
                                        className="h-20 animate-pulse rounded-lg bg-slate-100 dark:bg-slate-800"
                                    />
                                ))}
                            </div>
                        ) : detailError ? (
                            <div className="p-4">
                                <ErrorPanel title="Proposal detail could not load" message={detailError} />
                            </div>
                        ) : detail && proposal ? (
                            <div className="min-w-0">
                                <div className="border-b border-slate-200 px-4 py-4 dark:border-slate-800">
                                    <div className="flex flex-col gap-3 xl:flex-row xl:items-start xl:justify-between">
                                        <div className="min-w-0">
                                            <div className="flex flex-wrap items-center gap-2">
                                                <h2 className="text-lg font-bold text-slate-950 dark:text-white">
                                                    Proposal {shortHash(proposal.id, 8)}
                                                </h2>
                                                <ProposalStatusBadge status={proposal.status} />
                                                {expiry.expired && proposal.status === 'pending_review' && (
                                                    <span className="inline-flex items-center gap-1 rounded-md border border-amber-200 bg-amber-50 px-2 py-0.5 text-[11px] font-semibold text-amber-800 dark:border-amber-900/70 dark:bg-amber-950/40 dark:text-amber-200">
                                                        <AlertTriangle className="h-3 w-3" /> Expired — approval
                                                        disabled
                                                    </span>
                                                )}
                                            </div>
                                            <p className="mt-1 text-sm text-slate-600 dark:text-slate-400">
                                                {stateLabel(proposal.proposal_type)} · created{' '}
                                                {new Date(proposal.created_at).toLocaleString()} · {expiry.label}
                                            </p>
                                        </div>
                                        <div className="grid min-w-0 grid-cols-1 gap-2 text-xs sm:grid-cols-3 xl:w-[560px]">
                                            <div className="rounded-lg bg-slate-50 px-2.5 py-2 dark:bg-slate-950/60">
                                                <span className="block text-slate-500 dark:text-slate-400">
                                                    Payload hash
                                                </span>
                                                <span className="font-mono text-slate-900 dark:text-slate-100">
                                                    {shortHash(proposal.active_payload_sha256, 14)}
                                                </span>
                                            </div>
                                            <div className="rounded-lg bg-slate-50 px-2.5 py-2 dark:bg-slate-950/60">
                                                <span className="block text-slate-500 dark:text-slate-400">
                                                    Base-state hash
                                                </span>
                                                <span className="font-mono text-slate-900 dark:text-slate-100">
                                                    {shortHash(proposal.base_state_sha256, 14)}
                                                </span>
                                            </div>
                                            <div className="rounded-lg bg-slate-50 px-2.5 py-2 dark:bg-slate-950/60">
                                                <span className="block text-slate-500 dark:text-slate-400">Nonce</span>
                                                <span className="font-mono text-slate-900 dark:text-slate-100">
                                                    {proposal.nonce ? shortHash(proposal.nonce, 14) : 'Unavailable'}
                                                </span>
                                            </div>
                                        </div>
                                    </div>

                                    {(proposal.status === 'partially_applied' ||
                                        proposal.status === 'failed' ||
                                        proposal.status === 'stale') && (
                                        <div className="mt-3 rounded-lg border border-amber-200 bg-amber-50 px-3 py-2 text-sm text-amber-900 dark:border-amber-900/70 dark:bg-amber-950/35 dark:text-amber-100">
                                            Exact terminal state: <span className="font-mono">{proposal.status}</span>
                                            {proposal.failure_reason ? ` — ${proposal.failure_reason}` : ''}. Per-row
                                            outcomes below are authoritative; no rows are hidden.
                                        </div>
                                    )}
                                    {(proposal.status === 'applying' || proposal.status === 'approved') && (
                                        <div className="mt-3 flex items-start gap-2 rounded-lg border border-sky-200 bg-sky-50 px-3 py-2 text-sm text-sky-900 dark:border-sky-900/70 dark:bg-sky-950/35 dark:text-sky-100">
                                            <Loader2 className="mt-0.5 h-4 w-4 animate-spin" />
                                            <span>
                                                Approval is {stateLabel(proposal.status)}. Attempt{' '}
                                                {proposal.apply_attempts || 1}; heartbeat{' '}
                                                {proposal.apply_heartbeat_at
                                                    ? new Date(proposal.apply_heartbeat_at).toLocaleTimeString()
                                                    : 'not yet reported'}
                                                . Rows remain visible while outcomes are written.
                                            </span>
                                        </div>
                                    )}
                                </div>

                                <div className="grid gap-4 border-b border-slate-200 px-4 py-4 dark:border-slate-800 xl:grid-cols-[minmax(0,1fr)_360px]">
                                    <div className="min-w-0">
                                        <h3 className="flex items-center gap-2 text-sm font-bold text-slate-900 dark:text-white">
                                            <Fingerprint className="h-4 w-4" /> Provenance and approval binding
                                        </h3>
                                        <dl className="mt-3 grid grid-cols-1 gap-3 sm:grid-cols-2 2xl:grid-cols-3">
                                            <Field label="Created by">
                                                {actorLabel(proposal.actor_type, proposal.actor_user_id, actors)}
                                            </Field>
                                            <Field label="Agent provenance">
                                                {proposal.agent_provenance?.agent_name
                                                    ? `${proposal.agent_provenance.agent_name} ${proposal.agent_provenance.agent_version ?? ''}${
                                                          proposal.agent_provenance.model_version
                                                              ? ` · ${proposal.agent_provenance.model_version}`
                                                              : ''
                                                      }`
                                                    : 'No agent provenance disclosed'}
                                            </Field>
                                            <Field label="Rule / simulation">
                                                {proposal.rule_version_id
                                                    ? `Rule ${shortHash(proposal.rule_version_id, 8)}`
                                                    : 'No rule version'}
                                                {' · '}
                                                {proposal.simulation_id
                                                    ? `Simulation ${shortHash(proposal.simulation_id, 8)}`
                                                    : 'No simulation'}
                                            </Field>
                                            <Field label="Payload version" mono>
                                                {detail.payload_version
                                                    ? `v${detail.payload_version.version_number} · ${shortHash(detail.payload_version.id, 12)}`
                                                    : 'Unavailable'}
                                            </Field>
                                            <Field label="Payload SHA-256" mono>
                                                {proposal.active_payload_sha256}
                                            </Field>
                                            <Field label="Base-state SHA-256" mono>
                                                {proposal.base_state_sha256}
                                            </Field>
                                        </dl>
                                    </div>
                                    <div className="min-w-0 rounded-xl border border-slate-200 bg-slate-50 p-3 dark:border-slate-800 dark:bg-slate-950/50">
                                        <h3 className="flex items-center gap-2 text-sm font-bold text-slate-900 dark:text-white">
                                            <Info className="h-4 w-4" /> Safety boundary
                                        </h3>
                                        <ul className="mt-2 space-y-1.5 text-xs leading-relaxed text-slate-600 dark:text-slate-400">
                                            <li>Approval applies only selected staged-row effects.</li>
                                            <li>
                                                Unselected rows are recorded exactly as{' '}
                                                <span className="font-mono">not_selected</span>.
                                            </li>
                                            <li>
                                                No journal posting, reconciliation finalization, auto-apply, or hidden
                                                batch action exists here.
                                            </li>
                                            <li>
                                                Reserved/high-risk effect families are not selectable in this release.
                                            </li>
                                        </ul>
                                    </div>
                                </div>

                                {approvalOutcome && (
                                    <div
                                        className="border-b border-slate-200 px-4 py-3 dark:border-slate-800"
                                        role="status"
                                    >
                                        <div className="rounded-xl border border-emerald-200 bg-emerald-50 px-3 py-3 dark:border-emerald-900/70 dark:bg-emerald-950/35">
                                            <h3 className="flex items-center gap-2 text-sm font-bold text-emerald-950 dark:text-emerald-100">
                                                <CheckCircle2 className="h-4 w-4" />
                                                {approvalOutcome.idempotent_replay
                                                    ? 'Stored approval outcome replayed'
                                                    : 'Approval outcome recorded'}
                                            </h3>
                                            <p className="mt-1 text-sm text-emerald-900 dark:text-emerald-200">
                                                {approvalOutcome.mode === 'asynchronous'
                                                    ? 'Asynchronous apply started'
                                                    : `Proposal ${stateLabel(approvalOutcome.status)}`}
                                                : {approvalOutcome.applied_count} applied,{' '}
                                                {approvalOutcome.skipped_already_applied_count} already applied,{' '}
                                                {approvalOutcome.validation_failed_count} validation failed,{' '}
                                                {approvalOutcome.stale_count} stale,{' '}
                                                {approvalOutcome.not_selected_count} not_selected.
                                                {approvalOutcome.idempotent_replay
                                                    ? ' This is the stored exact outcome; no duplicate effects were applied.'
                                                    : ''}
                                            </p>
                                        </div>
                                    </div>
                                )}
                                {approvalError && (
                                    <div className="border-b border-slate-200 px-4 py-3 dark:border-slate-800">
                                        <ErrorPanel title="Approval was not accepted" message={approvalError} />
                                    </div>
                                )}

                                {rejectOutcome && (
                                    <div
                                        className="border-b border-slate-200 px-4 py-3 dark:border-slate-800"
                                        role="status"
                                    >
                                        <div className="rounded-xl border border-rose-200 bg-rose-50 px-3 py-3 text-sm text-rose-950 dark:border-rose-900/70 dark:bg-rose-950/35 dark:text-rose-100">
                                            <p className="font-bold">
                                                {rejectOutcome.idempotent_replay
                                                    ? 'Stored proposal rejection outcome replayed'
                                                    : 'Whole proposal rejected'}
                                            </p>
                                            <p className="mt-1">
                                                {rejectOutcome.feedback.length} negative feedback{' '}
                                                {rejectOutcome.feedback.length === 1 ? 'event was' : 'events were'}{' '}
                                                recorded as immutable audit evidence. Rejection applied to the whole
                                                proposal, not individual rows.
                                            </p>
                                        </div>
                                    </div>
                                )}
                                {rejectError && (
                                    <div className="border-b border-slate-200 px-4 py-3 dark:border-slate-800">
                                        <ErrorPanel title="Proposal rejection was not accepted" message={rejectError} />
                                    </div>
                                )}

                                <div className="px-4 py-4">
                                    <div className="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
                                        <div>
                                            <h2 className="text-base font-bold text-slate-950 dark:text-white">
                                                Exact effect rows
                                            </h2>
                                            <p className="mt-0.5 text-sm text-slate-600 dark:text-slate-400">
                                                Frozen before values come from the proposal base-state snapshot. After
                                                values are the exact effects in the active payload version.
                                            </p>
                                        </div>
                                        <div className="flex flex-wrap gap-2">
                                            <button
                                                type="button"
                                                onClick={selectEligible}
                                                disabled={eligibleRows.length === 0 || approving}
                                                className="min-h-10 cursor-pointer rounded-md border border-slate-300 px-3 text-sm font-semibold text-slate-700 hover:bg-slate-50 disabled:cursor-not-allowed disabled:opacity-50 dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-800"
                                            >
                                                Select {eligibleRows.length} eligible rows
                                            </button>
                                            <button
                                                type="button"
                                                onClick={clearSelection}
                                                disabled={selectedIds.size === 0 || approving}
                                                className="min-h-10 cursor-pointer rounded-md border border-slate-300 px-3 text-sm font-semibold text-slate-700 hover:bg-slate-50 disabled:cursor-not-allowed disabled:opacity-50 dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-800"
                                            >
                                                Clear selection
                                            </button>
                                        </div>
                                    </div>
                                    <div className="sr-only" aria-live="polite">
                                        {selectedIds.size} proposal {selectedIds.size === 1 ? 'row' : 'rows'} selected.{' '}
                                        {unselectedPendingCount} {unselectedPendingCount === 1 ? 'row' : 'rows'} will be
                                        not_selected if approval is submitted.
                                    </div>

                                    {rows.length === 0 ? (
                                        <div className="mt-4 rounded-xl border border-slate-200 px-4 py-8 text-center dark:border-slate-800">
                                            <FileSearch className="mx-auto h-8 w-8 text-slate-400" />
                                            <p className="mt-2 text-sm font-semibold text-slate-900 dark:text-white">
                                                No active payload items
                                            </p>
                                            <p className="mt-1 text-sm text-slate-600 dark:text-slate-400">
                                                The backend returned no item rows for this active payload version.
                                            </p>
                                        </div>
                                    ) : (
                                        <div className="mt-4 space-y-5">
                                            {[
                                                ...new Map(
                                                    rows.map((item) => [
                                                        item.action_family,
                                                        rows.filter((row) => row.action_family === item.action_family),
                                                    ]),
                                                ).entries(),
                                            ]
                                                .sort(([a], [b]) => a.localeCompare(b))
                                                .map(([family, familyRows]) => (
                                                    <section
                                                        key={family}
                                                        className="overflow-hidden rounded-xl border border-slate-200 dark:border-slate-800"
                                                    >
                                                        <header className="border-b border-slate-200 bg-slate-50 px-3 py-2.5 dark:border-slate-800 dark:bg-slate-950/50">
                                                            <h3 className="flex items-center gap-2 text-sm font-bold text-slate-900 dark:text-white">
                                                                <Tag className="h-4 w-4" />
                                                                {FAMILY_LABELS[family]?.heading ??
                                                                    stateLabel(family)} ·{' '}
                                                                {familyRows.length} exact effects
                                                            </h3>
                                                            <p className="mt-0.5 text-xs text-slate-600 dark:text-slate-400">
                                                                Grouped only for review; each row below has its own
                                                                explicit selection and outcome.
                                                            </p>
                                                        </header>
                                                        <ul className="divide-y divide-slate-200 dark:divide-slate-800">
                                                            {familyRows.map((item) => {
                                                                const disabledReason = proposal
                                                                    ? rowDisabledReason(
                                                                          item,
                                                                          proposal,
                                                                          canApprove,
                                                                          expiry.expired,
                                                                      )
                                                                    : 'No proposal';
                                                                const selected = selectedIds.has(item.proposal_item_id);
                                                                const diff = exactDiff(item, accounts, parties);
                                                                return (
                                                                    <li
                                                                        key={item.proposal_item_id}
                                                                        className="min-w-0 px-3 py-3"
                                                                    >
                                                                        <div className="flex min-w-0 items-start gap-3">
                                                                            <input
                                                                                id={`proposal-row-${item.proposal_item_id}`}
                                                                                type="checkbox"
                                                                                checked={selected}
                                                                                disabled={
                                                                                    Boolean(disabledReason) || approving
                                                                                }
                                                                                onChange={() => toggleRow(item)}
                                                                                aria-label={`Select ${familyCopy(item.action_family, 1)} for ${item.description} on ${item.transaction_date}`}
                                                                                className="mt-1 h-5 w-5 shrink-0 rounded border-slate-300 text-[#2a9d8f] focus:ring-[#2a9d8f] disabled:cursor-not-allowed disabled:opacity-45"
                                                                            />
                                                                            <div className="min-w-0 flex-1">
                                                                                <div className="flex min-w-0 flex-col gap-2 md:flex-row md:items-start md:justify-between">
                                                                                    <div className="min-w-0">
                                                                                        <label
                                                                                            htmlFor={`proposal-row-${item.proposal_item_id}`}
                                                                                            className="block cursor-pointer text-sm font-semibold wrap-anywhere text-slate-950 dark:text-white"
                                                                                        >
                                                                                            {item.transaction_date} ·{' '}
                                                                                            {item.description}
                                                                                        </label>
                                                                                        <p className="mt-0.5 text-xs wrap-anywhere text-slate-500 dark:text-slate-400">
                                                                                            {sourceLabel(item)} ·{' '}
                                                                                            {item.payee_name ??
                                                                                                'No payee'}{' '}
                                                                                            · ingestion{' '}
                                                                                            {stateLabel(
                                                                                                item.ingestion_state,
                                                                                            )}{' '}
                                                                                            · review{' '}
                                                                                            {stateLabel(
                                                                                                item.review_state,
                                                                                            )}
                                                                                        </p>
                                                                                    </div>
                                                                                    <div className="shrink-0 text-left md:text-right">
                                                                                        <p className="text-sm font-bold tabular-nums text-slate-950 dark:text-white">
                                                                                            {formatMoney(
                                                                                                item.amount,
                                                                                                item.currency_code,
                                                                                            )}
                                                                                        </p>
                                                                                        <p className="text-[11px] text-slate-500 dark:text-slate-400">
                                                                                            {item.currency_code} ·{' '}
                                                                                            {stateLabel(item.direction)}
                                                                                        </p>
                                                                                    </div>
                                                                                </div>

                                                                                <div className="mt-3 grid min-w-0 gap-2 rounded-lg bg-slate-50 p-2.5 dark:bg-slate-950/60 sm:grid-cols-[minmax(0,1fr)_auto_minmax(0,1fr)] sm:items-center">
                                                                                    <div className="min-w-0">
                                                                                        <span className="block text-[10px] font-semibold tracking-wide text-slate-500 uppercase dark:text-slate-400">
                                                                                            Frozen before · {diff.label}
                                                                                        </span>
                                                                                        <span className="mt-0.5 block text-sm wrap-anywhere text-slate-800 dark:text-slate-200">
                                                                                            {diff.before}
                                                                                        </span>
                                                                                    </div>
                                                                                    <span
                                                                                        className="hidden text-slate-400 sm:block"
                                                                                        aria-hidden="true"
                                                                                    >
                                                                                        →
                                                                                    </span>
                                                                                    <div className="min-w-0">
                                                                                        <span className="block text-[10px] font-semibold tracking-wide text-slate-500 uppercase dark:text-slate-400">
                                                                                            Proposed after ·{' '}
                                                                                            {diff.label}
                                                                                        </span>
                                                                                        <span className="mt-0.5 block text-sm font-semibold wrap-anywhere text-slate-950 dark:text-white">
                                                                                            {diff.after}
                                                                                        </span>
                                                                                    </div>
                                                                                </div>

                                                                                <RuleProvenancePanel
                                                                                    links={
                                                                                        ruleProvenanceByItem.get(
                                                                                            item.proposal_item_id,
                                                                                        ) ?? []
                                                                                    }
                                                                                    batch={detail.rule_generation_batch}
                                                                                    outcome={item.outcome_status}
                                                                                />

                                                                                <div className="mt-2 flex flex-wrap items-center gap-1.5">
                                                                                    {item.outcome_status ? (
                                                                                        <OutcomeBadge
                                                                                            outcome={
                                                                                                item.outcome_status
                                                                                            }
                                                                                            reason={item.outcome_reason}
                                                                                        />
                                                                                    ) : !selected &&
                                                                                      proposal.status ===
                                                                                          'pending_review' ? (
                                                                                        <span className="inline-flex rounded-md border border-slate-200 bg-slate-50 px-1.5 py-0.5 font-mono text-[10px] font-semibold text-slate-700 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300">
                                                                                            not_selected
                                                                                        </span>
                                                                                    ) : null}
                                                                                    {selected && (
                                                                                        <span className="inline-flex rounded-md border border-sky-200 bg-sky-50 px-1.5 py-0.5 text-[10px] font-semibold text-sky-800 dark:border-sky-900/70 dark:bg-sky-950/40 dark:text-sky-200">
                                                                                            selected for approval
                                                                                        </span>
                                                                                    )}
                                                                                    {disabledReason && (
                                                                                        <span className="inline-flex max-w-full rounded-md border border-amber-200 bg-amber-50 px-1.5 py-0.5 text-[10px] font-semibold wrap-anywhere text-amber-800 dark:border-amber-900/70 dark:bg-amber-950/40 dark:text-amber-200">
                                                                                            {disabledReason}
                                                                                        </span>
                                                                                    )}
                                                                                    {item.outcome_reason && (
                                                                                        <span className="text-xs wrap-anywhere text-slate-500 dark:text-slate-400">
                                                                                            {item.outcome_reason}
                                                                                        </span>
                                                                                    )}
                                                                                </div>

                                                                                <div className="mt-2 grid gap-2 md:grid-cols-2">
                                                                                    <JsonDetails
                                                                                        label="Exact effect payload"
                                                                                        value={item.effect}
                                                                                    />
                                                                                    <JsonDetails
                                                                                        label="Base entity references"
                                                                                        value={item.base_entity_refs}
                                                                                    />
                                                                                </div>
                                                                            </div>
                                                                        </div>
                                                                    </li>
                                                                );
                                                            })}
                                                        </ul>
                                                    </section>
                                                ))}
                                        </div>
                                    )}
                                </div>

                                <div className="border-t border-slate-200 px-4 py-4 dark:border-slate-800">
                                    <details className="rounded-xl border border-slate-200 dark:border-slate-800">
                                        <summary className="flex min-h-11 cursor-pointer items-center gap-2 px-3 text-sm font-bold text-slate-900 dark:text-white">
                                            <History className="h-4 w-4" /> Audit events and application records
                                        </summary>
                                        <div className="grid gap-4 border-t border-slate-200 px-3 py-3 dark:border-slate-800 xl:grid-cols-2">
                                            <div className="min-w-0">
                                                <h3 className="text-xs font-bold tracking-wide text-slate-500 uppercase dark:text-slate-400">
                                                    Proposal events
                                                </h3>
                                                {detail.events.length > 0 ? (
                                                    <ul className="mt-2 space-y-2">
                                                        {detail.events.map((event) => (
                                                            <li
                                                                key={event.id}
                                                                className="rounded-lg bg-slate-50 px-2.5 py-2 text-xs dark:bg-slate-950/60"
                                                            >
                                                                <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                                                                    <span className="font-semibold text-slate-900 dark:text-white">
                                                                        {event.event_type}
                                                                    </span>
                                                                    <span className="text-slate-500 dark:text-slate-400">
                                                                        {new Date(event.created_at).toLocaleString()}
                                                                    </span>
                                                                </div>
                                                                <p className="mt-1 text-slate-600 dark:text-slate-400">
                                                                    {actorLabel(
                                                                        event.actor_type,
                                                                        event.actor_user_id,
                                                                        actors,
                                                                    )}
                                                                    {event.previous_status || event.next_status
                                                                        ? ` · ${stateLabel(event.previous_status)} → ${stateLabel(event.next_status)}`
                                                                        : ''}
                                                                    {event.reason ? ` · ${event.reason}` : ''}
                                                                </p>
                                                            </li>
                                                        ))}
                                                    </ul>
                                                ) : (
                                                    <p className="mt-2 text-sm text-slate-500 dark:text-slate-400">
                                                        No events disclosed.
                                                    </p>
                                                )}
                                            </div>
                                            <div className="min-w-0">
                                                <h3 className="text-xs font-bold tracking-wide text-slate-500 uppercase dark:text-slate-400">
                                                    Effect application records
                                                </h3>
                                                {detail.applications.length > 0 ? (
                                                    <ul className="mt-2 space-y-2">
                                                        {detail.applications.map((application) => (
                                                            <li
                                                                key={application.id}
                                                                className="rounded-lg bg-slate-50 px-2.5 py-2 text-xs dark:bg-slate-950/60"
                                                            >
                                                                <div className="flex flex-wrap items-center gap-1.5">
                                                                    <OutcomeBadge
                                                                        outcome={application.outcome_status}
                                                                        reason={application.outcome_reason}
                                                                    />
                                                                    <span className="font-semibold text-slate-900 dark:text-white">
                                                                        {stateLabel(application.action_family)}
                                                                    </span>
                                                                    <span className="text-slate-500 dark:text-slate-400">
                                                                        attempt {application.attempt} · chunk{' '}
                                                                        {application.chunk_index}
                                                                    </span>
                                                                </div>
                                                                <p className="mt-1 wrap-anywhere text-slate-600 dark:text-slate-400">
                                                                    Item {shortHash(application.proposal_item_id, 8)} ·
                                                                    token {shortHash(application.apply_token, 8)} ·{' '}
                                                                    {new Date(application.created_at).toLocaleString()}
                                                                </p>
                                                                {(() => {
                                                                    const ruleLinks =
                                                                        ruleProvenanceByApplication.get(
                                                                            application.id,
                                                                        ) ?? [];
                                                                    if (ruleLinks.length === 0) {
                                                                        return (
                                                                            <p className="mt-1 text-xs wrap-anywhere text-slate-600 dark:text-slate-400">
                                                                                Manual or unlinked effect application —
                                                                                no rule provenance.
                                                                            </p>
                                                                        );
                                                                    }
                                                                    return (
                                                                        <ul className="mt-1 space-y-1">
                                                                            {ruleLinks.map((ruleLink, index) => (
                                                                                <li
                                                                                    key={
                                                                                        ruleLink.rule_effect_application_id ??
                                                                                        ruleLink.rule_proposal_item_id
                                                                                    }
                                                                                    className="text-xs wrap-anywhere text-slate-600 dark:text-slate-400"
                                                                                >
                                                                                    Rule chain
                                                                                    {ruleLinks.length > 1
                                                                                        ? ` ${index + 1}`
                                                                                        : ''}
                                                                                    :{' '}
                                                                                    <Link
                                                                                        href={`/w/${slug}/rules?rule=${encodeURIComponent(ruleLink.rule_id)}`}
                                                                                        className="font-semibold text-[#1f7a6f] underline decoration-emerald-300 underline-offset-2 hover:text-[#176458] focus:outline-none focus:ring-2 focus:ring-[#2a9d8f] dark:text-emerald-300"
                                                                                    >
                                                                                        {ruleLink.rule_name ??
                                                                                            ruleLink.rule_source ??
                                                                                            shortHash(
                                                                                                ruleLink.rule_id,
                                                                                                8,
                                                                                            )}
                                                                                    </Link>{' '}
                                                                                    · v{ruleLink.rule_version_number}{' '}
                                                                                    hash{' '}
                                                                                    {shortHash(
                                                                                        ruleLink.rule_canonical_sha256,
                                                                                        10,
                                                                                    )}{' '}
                                                                                    · evaluation{' '}
                                                                                    {shortHash(
                                                                                        ruleLink.rule_evaluation_id,
                                                                                        8,
                                                                                    )}{' '}
                                                                                    input{' '}
                                                                                    {shortHash(
                                                                                        ruleLink.evaluation_input_sha256,
                                                                                        10,
                                                                                    )}{' '}
                                                                                    · rule application{' '}
                                                                                    {shortHash(
                                                                                        ruleLink.rule_effect_application_id,
                                                                                        8,
                                                                                    )}{' '}
                                                                                    hash{' '}
                                                                                    {shortHash(
                                                                                        ruleLink.application_canonical_provenance_sha256,
                                                                                        10,
                                                                                    )}
                                                                                </li>
                                                                            ))}
                                                                        </ul>
                                                                    );
                                                                })()}
                                                            </li>
                                                        ))}
                                                    </ul>
                                                ) : (
                                                    <p className="mt-2 text-sm text-slate-500 dark:text-slate-400">
                                                        No application records yet.
                                                    </p>
                                                )}
                                            </div>
                                        </div>
                                    </details>
                                </div>

                                {proposal.status === 'pending_review' && (
                                    <div className="sticky bottom-0 z-20 border-t border-slate-200 bg-white/95 px-4 py-3 backdrop-blur dark:border-slate-800 dark:bg-slate-900/95">
                                        {!canApprove ? (
                                            <p className="text-sm text-amber-800 dark:text-amber-200">
                                                Approval controls are hidden because your role cannot post journals.
                                            </p>
                                        ) : expiry.expired && !rejectConfirming ? (
                                            <div className="flex flex-col gap-3 lg:flex-row lg:items-center lg:justify-between">
                                                <p className="text-sm font-semibold text-amber-800 dark:text-amber-200">
                                                    This proposal is expired. Approval is disabled; regenerate a fresh
                                                    proposal from current state. Whole-proposal rejection remains
                                                    available and terminally releases its overlap fencing.
                                                </p>
                                                <button
                                                    type="button"
                                                    onClick={() => setRejectConfirming(true)}
                                                    disabled={approving || rejecting}
                                                    className="inline-flex min-h-11 cursor-pointer items-center justify-center rounded-md border border-rose-300 px-4 text-sm font-bold text-rose-700 hover:bg-rose-50 focus:ring-2 focus:ring-rose-400 focus:outline-none disabled:cursor-not-allowed disabled:opacity-55 dark:border-rose-800 dark:text-rose-300 dark:hover:bg-rose-950/30"
                                                >
                                                    Reject whole proposal
                                                </button>
                                            </div>
                                        ) : confirming && !expiry.expired ? (
                                            <div className="rounded-xl border border-[#2a9d8f]/40 bg-[#2a9d8f]/5 p-3 dark:border-[#2a9d8f]/50 dark:bg-[#2a9d8f]/10">
                                                <h3 className="text-sm font-bold text-slate-950 dark:text-white">
                                                    Confirm exact approval
                                                </h3>
                                                <p className="mt-1 text-sm text-slate-700 dark:text-slate-300">
                                                    {approvalLabel}. {unselectedRowsCopy(unselectedPendingCount)} will
                                                    be recorded exactly as{' '}
                                                    <span className="font-mono">not_selected</span> and receive no
                                                    effect.
                                                </p>
                                                <p className="mt-1 text-xs text-slate-600 dark:text-slate-400">
                                                    Payload {shortHash(proposal.active_payload_sha256, 12)} · base state{' '}
                                                    {shortHash(proposal.base_state_sha256, 12)} · nonce{' '}
                                                    {proposal.nonce ? shortHash(proposal.nonce, 12) : 'unavailable'} ·
                                                    idempotency key {shortHash(approvalKey, 18)}
                                                </p>
                                                <div className="mt-3 flex flex-col gap-2 sm:flex-row">
                                                    <button
                                                        type="button"
                                                        onClick={() => void approveSelection()}
                                                        disabled={
                                                            approving || selectedRows.length === 0 || !proposal.nonce
                                                        }
                                                        className="inline-flex min-h-11 flex-1 cursor-pointer items-center justify-center gap-2 rounded-md bg-[#2a9d8f] px-4 text-sm font-bold text-white hover:bg-[#23867a] focus:ring-2 focus:ring-[#2a9d8f] focus:outline-none disabled:cursor-not-allowed disabled:opacity-55"
                                                    >
                                                        {approving && <Loader2 className="h-4 w-4 animate-spin" />}
                                                        {approving ? 'Applying selected effects…' : approvalLabel}
                                                    </button>
                                                    <button
                                                        type="button"
                                                        onClick={() => setConfirming(false)}
                                                        disabled={approving}
                                                        className="min-h-11 cursor-pointer rounded-md border border-slate-300 px-4 text-sm font-semibold text-slate-700 hover:bg-slate-50 disabled:cursor-not-allowed disabled:opacity-55 dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-800"
                                                    >
                                                        Back to row review
                                                    </button>
                                                </div>
                                            </div>
                                        ) : rejectConfirming ? (
                                            <div className="rounded-xl border border-rose-300 bg-rose-50 p-3 dark:border-rose-800 dark:bg-rose-950/25">
                                                <h3 className="text-sm font-bold text-rose-950 dark:text-rose-100">
                                                    Confirm whole-proposal rejection
                                                </h3>
                                                <p className="mt-1 text-sm text-rose-900 dark:text-rose-200">
                                                    This rejects the entire pending proposal and records negative
                                                    feedback for every staged category, party, and tag effect in it. It
                                                    is not a per-row rejection or selective suppression.
                                                </p>
                                                <label className="mt-3 block text-xs font-semibold text-rose-950 dark:text-rose-100">
                                                    Optional rejection reason
                                                    <textarea
                                                        value={rejectReason}
                                                        onChange={(event) => setRejectReason(event.target.value)}
                                                        rows={2}
                                                        maxLength={1024}
                                                        disabled={rejecting}
                                                        className="mt-1 min-h-10 w-full rounded-md border border-rose-300 bg-white px-3 py-2 text-sm text-slate-900 focus:border-rose-500 focus:ring-2 focus:ring-rose-300 focus:outline-none disabled:opacity-60 dark:border-rose-800 dark:bg-slate-900 dark:text-slate-100"
                                                        placeholder="Why is the whole proposal wrong?"
                                                    />
                                                </label>
                                                <div className="mt-3 flex flex-col gap-2 sm:flex-row">
                                                    <button
                                                        type="button"
                                                        onClick={() => void rejectProposal()}
                                                        disabled={rejecting}
                                                        className="inline-flex min-h-11 flex-1 cursor-pointer items-center justify-center gap-2 rounded-md bg-rose-700 px-4 text-sm font-bold text-white hover:bg-rose-800 focus:ring-2 focus:ring-rose-400 focus:outline-none disabled:cursor-not-allowed disabled:opacity-55"
                                                    >
                                                        {rejecting && <Loader2 className="h-4 w-4 animate-spin" />}
                                                        {rejecting
                                                            ? 'Rejecting whole proposal…'
                                                            : 'Reject whole proposal'}
                                                    </button>
                                                    <button
                                                        type="button"
                                                        onClick={() => setRejectConfirming(false)}
                                                        disabled={rejecting}
                                                        className="min-h-11 cursor-pointer rounded-md border border-slate-300 px-4 text-sm font-semibold text-slate-700 hover:bg-slate-50 disabled:cursor-not-allowed disabled:opacity-55 dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-800"
                                                    >
                                                        Back to row review
                                                    </button>
                                                </div>
                                            </div>
                                        ) : (
                                            <div className="flex flex-col gap-2 lg:flex-row lg:items-center lg:justify-between">
                                                <p className="text-sm text-slate-600 dark:text-slate-400">
                                                    {selectedRows.length} selected · {unselectedPendingCount} currently{' '}
                                                    <span className="font-mono">not_selected</span>
                                                </p>
                                                <div className="flex flex-col gap-2 sm:flex-row">
                                                    <button
                                                        type="button"
                                                        onClick={() => setRejectConfirming(true)}
                                                        disabled={approving || rejecting}
                                                        className="inline-flex min-h-11 cursor-pointer items-center justify-center rounded-md border border-rose-300 px-4 text-sm font-bold text-rose-700 hover:bg-rose-50 focus:ring-2 focus:ring-rose-400 focus:outline-none disabled:cursor-not-allowed disabled:opacity-55 dark:border-rose-800 dark:text-rose-300 dark:hover:bg-rose-950/30"
                                                    >
                                                        Reject whole proposal
                                                    </button>
                                                    <button
                                                        type="button"
                                                        onClick={() => setConfirming(true)}
                                                        disabled={
                                                            selectedRows.length === 0 ||
                                                            approving ||
                                                            rejecting ||
                                                            !proposal.nonce
                                                        }
                                                        className="inline-flex min-h-11 cursor-pointer items-center justify-center rounded-md bg-[#2a9d8f] px-4 text-sm font-bold text-white hover:bg-[#23867a] focus:ring-2 focus:ring-[#2a9d8f] focus:outline-none disabled:cursor-not-allowed disabled:opacity-55"
                                                    >
                                                        {approvalLabel}
                                                    </button>
                                                </div>
                                            </div>
                                        )}
                                    </div>
                                )}
                            </div>
                        ) : (
                            <div className="px-4 py-12 text-center">
                                <FileSearch className="mx-auto h-9 w-9 text-slate-400" />
                                <h2 className="mt-2 text-sm font-semibold text-slate-900 dark:text-white">
                                    Select a proposal
                                </h2>
                                <p className="mt-1 text-sm text-slate-600 dark:text-slate-400">
                                    Exact grouped diffs, provenance, and row outcomes will appear here.
                                </p>
                            </div>
                        )}
                    </section>
                </div>
            </div>
        </AppLayout>
    );
}
