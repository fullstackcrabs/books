import { Head, Link, router, usePage } from '@inertiajs/react';
import {
    ArrowLeft,
    CheckCircle2,
    Clock,
    Lock,
    PanelLeft,
    PanelRight,
    Plus,
    RotateCcw,
    Search,
    ShieldCheck,
    SlidersHorizontal,
    Upload,
} from 'lucide-react';
import { useEffect, useMemo, useState } from 'react';
import {
    canPairLines,
    computeReconciliationSummary,
    RECON_STATUS_LABELS,
    RECON_STATUS_STYLES,
    type ParsedStatementCsvRow,
} from '@/components/reconciliations/helpers';
import { ImportStatementCsvModal } from '@/components/reconciliations/ImportStatementCsvModal';
import { LedgerTransactionsList } from '@/components/reconciliations/LedgerTransactionsList';
import {
    ReconciliationDocumentViewer,
    type BboxMatchCandidate,
    type StatementBoundingBox,
} from '@/components/reconciliations/ReconciliationDocumentViewer';
import { ReconciliationSidebar } from '@/components/reconciliations/ReconciliationSidebar';
import {
    ReconfigureReconciliationModal,
    type ReconfigureReconciliationPayload,
} from '@/components/reconciliations/ReconfigureReconciliationModal';
import { ReconSummary } from '@/components/reconciliations/ReconSummary';
import { StatementLinesList } from '@/components/reconciliations/StatementLinesList';
import { ConfirmModal } from '@/components/shared/ConfirmModal';
import { inputClass, labelClass } from '@/components/transactions/constants';
import { safeMoneyToMinorUnits } from '@/components/transactions/helpers';
import { Modal } from '@/components/ui/Modal';
import { useToast } from '@/components/ui/Toast';
import { useWorkspaceRealtime } from '@/hooks/useWorkspaceRealtime';
import { AppLayout } from '@/layouts/AppLayout';
import { getCsrfHeaders } from '@/lib/csrf';
import { formatMoney, getCurrencyMeta } from '@/lib/money';
import {
    canClosePeriod,
    canManageWorkspace,
    canReconcile,
    workspacePath,
    type ReconciliationCommentItem,
    type ReconciliationDetail,
    type SharedProps,
} from '@/types/books';

interface ReconciliationsShowProps {
    reconciliation: ReconciliationDetail;
    comments?: ReconciliationCommentItem[];
}

export default function ReconciliationsShow({ reconciliation, comments = [] }: ReconciliationsShowProps) {
    const { auth, workspace } = usePage<SharedProps>().props;
    const { showToast } = useToast();

    const slug = workspace?.slug ?? 'default';
    const currency = reconciliation.currency_code || workspace?.functional_currency || 'PHP';
    const allowReconcile = canReconcile(workspace?.role);
    const allowReopen = canClosePeriod(workspace?.role);
    const canDeleteAnyComment = canManageWorkspace(workspace?.role);
    const readOnly = !allowReconcile || reconciliation.status !== 'in_progress';

    const [selectedStatementId, setSelectedStatementId] = useState<string | null>(null);
    const [reconcileTargetLedgerId, setReconcileTargetLedgerId] = useState<string | null>(null);
    const [matchingLineId, setMatchingLineId] = useState<string | null>(null);
    const [hoveredStatementLineId, setHoveredStatementLineId] = useState<string | null>(null);
    const [hoverSource, setHoverSource] = useState<'viewer' | 'statement' | 'ledger' | 'sidebar' | null>(null);
    const [pendingScrollTarget, setPendingScrollTarget] = useState<{
        type: 'statement' | 'ledger';
        id: string;
    } | null>(null);
    const [hoveredMatchId, setHoveredMatchId] = useState<string | null>(null);
    const [showLeftPanel, setShowLeftPanel] = useState(true);
    const [showRightPanel, setShowRightPanel] = useState(true);
    const [statementPage, setStatementPage] = useState(1);
    const [search, setSearch] = useState('');
    const [matchFilter, setMatchFilter] = useState<'all' | 'unmatched' | 'matched'>('all');
    const [importOpen, setImportOpen] = useState(false);
    const [reconfigureOpen, setReconfigureOpen] = useState(false);
    const [finalizeOpen, setFinalizeOpen] = useState(false);
    const [reopenOpen, setReopenOpen] = useState(false);
    const [reopenReason, setReopenReason] = useState('');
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

    const matchByStatementId = useMemo(() => {
        const map = new Map<string, (typeof reconciliation.matches)[number]>();
        for (const m of reconciliation.matches) map.set(m.statement_line_id, m);
        return map;
    }, [reconciliation.matches]);

    const matchById = useMemo(() => {
        const map = new Map<string, (typeof reconciliation.matches)[number]>();
        for (const m of reconciliation.matches) map.set(m.id, m);
        return map;
    }, [reconciliation.matches]);

    const boundingBoxes = useMemo<StatementBoundingBox[]>(() => {
        const byLineId = new Map<string, StatementBoundingBox>();
        const lineById = new Map(reconciliation.statement_lines.map((l) => [l.id, l]));

        for (const b of reconciliation.statement_line_bounding_boxes ?? []) {
            const sl = lineById.get(b.statement_line_id);
            const status: StatementBoundingBox['status'] =
                sl?.status === 'ignored'
                    ? 'ignored'
                    : matchedStatementIds.has(b.statement_line_id)
                      ? 'matched'
                      : 'unmatched';
            const rawAmount = b.amount ?? sl?.amount;
            byLineId.set(b.statement_line_id, {
                statementLineId: b.statement_line_id,
                label: b.label ?? sl?.description ?? 'Statement line',
                amount: rawAmount ? formatMoney(rawAmount, currency) : undefined,
                bbox: b.bbox,
                page: b.page ?? 0,
                status,
            });
        }

        for (const sl of reconciliation.statement_lines) {
            if (!sl.bbox || byLineId.has(sl.id)) continue;
            const status: StatementBoundingBox['status'] =
                sl.status === 'ignored' ? 'ignored' : matchedStatementIds.has(sl.id) ? 'matched' : 'unmatched';
            byLineId.set(sl.id, {
                statementLineId: sl.id,
                label: sl.description,
                amount: formatMoney(sl.amount, currency),
                bbox: sl.bbox,
                page: sl.page ?? 0,
                status,
            });
        }

        return Array.from(byLineId.values());
    }, [reconciliation.statement_line_bounding_boxes, reconciliation.statement_lines, matchedStatementIds, currency]);

    const boxedStatementIds = useMemo(() => new Set(boundingBoxes.map((b) => b.statementLineId)), [boundingBoxes]);

    const hasStatementSnapshot = Boolean(
        reconciliation.statement_preview_image_url ||
        (reconciliation.statement_page_image_urls && reconciliation.statement_page_image_urls.length > 0),
    );

    const statementLineById = useMemo(
        () => new Map(reconciliation.statement_lines.map((l) => [l.id, l])),
        [reconciliation.statement_lines],
    );

    const selectedStatementLine = selectedStatementId ? (statementLineById.get(selectedStatementId) ?? null) : null;

    const reconcileTargetLedgerLine = useMemo(
        () =>
            reconcileTargetLedgerId
                ? (reconciliation.ledger_lines.find((l) => l.journal_line_id === reconcileTargetLedgerId) ?? null)
                : null,
        [reconcileTargetLedgerId, reconciliation.ledger_lines],
    );

    const matchCandidateByLineId = useMemo(() => {
        const minor = getCurrencyMeta(currency).minorUnits;
        const unmatchedLedgerByMinor = new Map<string, BboxMatchCandidate | null>();
        for (const ll of reconciliation.ledger_lines) {
            if (matchedLedgerIds.has(ll.journal_line_id)) continue;
            const key = safeMoneyToMinorUnits(ll.signed_amount, minor).toString();
            if (unmatchedLedgerByMinor.has(key)) {
                // Ambiguous: multiple unmatched ledger entries share this exact amount — do not auto-suggest one.
                unmatchedLedgerByMinor.set(key, null);
            } else {
                unmatchedLedgerByMinor.set(key, {
                    journalLineId: ll.journal_line_id,
                    entryNumber: ll.entry_number,
                    description: ll.description,
                    partyName: ll.party_name,
                });
            }
        }
        const map = new Map<string, BboxMatchCandidate>();
        for (const sl of reconciliation.statement_lines) {
            if (sl.status === 'ignored' || matchedStatementIds.has(sl.id)) continue;
            const key = safeMoneyToMinorUnits(sl.amount, minor).toString();
            const candidate = unmatchedLedgerByMinor.get(key);
            if (candidate) {
                map.set(sl.id, candidate);
            }
        }
        return map;
    }, [reconciliation.ledger_lines, reconciliation.statement_lines, matchedLedgerIds, matchedStatementIds, currency]);

    const unmatchedLedgerCount = useMemo(
        () => reconciliation.ledger_lines.filter((l) => !matchedLedgerIds.has(l.journal_line_id)).length,
        [reconciliation.ledger_lines, matchedLedgerIds],
    );

    const statementPageCount = Math.max(
        reconciliation.statement_page_count ?? 1,
        reconciliation.statement_page_image_urls?.length ?? 1,
    );

    const activeStatementLineId = useMemo(() => {
        if (hoveredStatementLineId) return hoveredStatementLineId;
        if (hoveredMatchId) return matchById.get(hoveredMatchId)?.statement_line_id ?? null;
        return null;
    }, [hoveredStatementLineId, hoveredMatchId, matchById]);

    // Bidirectional hover: auto-switch statement viewer page (without snapping back on manual page turns);
    // when hovering a bounding box on the left statement, smoothly auto-scroll its matched Journal Entry
    // ONLY within its own scroll container (never scrolling the outer window under a stationary cursor).
    useEffect(() => {
        if (!activeStatementLineId) return;
        const box = boundingBoxes.find((b) => b.statementLineId === activeStatementLineId);
        if (box) {
            const targetPage = box.page + 1;
            if (targetPage >= 1 && targetPage <= statementPageCount) {
                setStatementPage((prev) => (prev === targetPage ? prev : targetPage));
            }
        }
        if (hoverSource === 'viewer') {
            const scrollWithinContainer = (el: Element | null) => {
                if (!el) return;
                let parent = el.parentElement;
                while (parent && parent !== document.body && parent !== document.documentElement) {
                    const { overflowY } = window.getComputedStyle(parent);
                    if ((overflowY === 'auto' || overflowY === 'scroll') && parent.scrollHeight > parent.clientHeight) {
                        const parentRect = parent.getBoundingClientRect();
                        const visibleTop = Math.max(parentRect.top, 0);
                        const visibleBottom = Math.min(parentRect.bottom, window.innerHeight);
                        if (visibleBottom <= visibleTop) return;
                        const elRect = el.getBoundingClientRect();
                        if (elRect.top < visibleTop) {
                            parent.scrollBy({ top: elRect.top - visibleTop - 12, behavior: 'smooth' });
                        } else if (elRect.bottom > visibleBottom) {
                            parent.scrollBy({ top: elRect.bottom - visibleBottom + 12, behavior: 'smooth' });
                        }
                        return;
                    }
                    parent = parent.parentElement;
                }
            };
            if (hasStatementSnapshot) {
                const matched = matchByStatementId.get(activeStatementLineId);
                if (matched) {
                    scrollWithinContainer(
                        document.querySelector(`[data-journal-line-id="${matched.journal_line_id}"]`),
                    );
                }
            } else {
                scrollWithinContainer(document.querySelector(`[data-statement-line-id="${activeStatementLineId}"]`));
            }
        }
    }, [
        activeStatementLineId,
        hoverSource,
        hasStatementSnapshot,
        boundingBoxes,
        statementPageCount,
        matchByStatementId,
    ]);

    // Deferred scroll after revealing a previously filtered-out row
    useEffect(() => {
        if (!pendingScrollTarget) return;
        const selector =
            pendingScrollTarget.type === 'ledger'
                ? `[data-journal-line-id="${pendingScrollTarget.id}"]`
                : `[data-statement-line-id="${pendingScrollTarget.id}"]`;
        const row = document.querySelector(selector);
        if (row && typeof row.scrollIntoView === 'function') {
            row.scrollIntoView({ behavior: 'smooth', block: 'center' });
            setPendingScrollTarget(null);
        }
    }, [pendingScrollTarget, matchFilter, search]);

    const handleHoverFromViewer = (lineId: string | null) => {
        setHoverSource(lineId ? 'viewer' : null);
        setHoveredStatementLineId(lineId);
        if (lineId) {
            const m = matchByStatementId.get(lineId);
            setHoveredMatchId(m ? m.id : null);
        } else {
            setHoveredMatchId(null);
        }
    };

    const handleHoverFromSidebar = (lineId: string | null) => {
        setHoverSource(lineId ? 'sidebar' : null);
        setHoveredStatementLineId(lineId);
        if (lineId) {
            const m = matchByStatementId.get(lineId);
            setHoveredMatchId(m ? m.id : null);
        } else {
            setHoveredMatchId(null);
        }
    };

    const handleSelectFromViewer = (lineId: string) => {
        setReconcileTargetLedgerId(null);
        if (hasStatementSnapshot) {
            const targetBox = boundingBoxes.find((b) => b.statementLineId === lineId);
            if (targetBox) {
                const targetPage = targetBox.page + 1;
                if (targetPage >= 1 && targetPage <= statementPageCount) {
                    setStatementPage(targetPage);
                }
            }
            const matched = matchByStatementId.get(lineId);
            if (matched) {
                const isLedgerVisible = filteredLedgerLines.some((l) => l.journal_line_id === matched.journal_line_id);
                if (!isLedgerVisible) {
                    setMatchFilter('all');
                    setSearch('');
                    setPendingScrollTarget({ type: 'ledger', id: matched.journal_line_id });
                } else {
                    const row = document.querySelector(`[data-journal-line-id="${matched.journal_line_id}"]`);
                    if (row && typeof row.scrollIntoView === 'function') {
                        row.scrollIntoView({ behavior: 'smooth', block: 'center' });
                    }
                }
                return;
            }
            if (readOnly) return;
            // Selecting an unmatched statement box: ensure unmatched journal entries are visible to pair with
            if (matchFilter === 'matched') {
                setMatchFilter('all');
            }
            setSelectedStatementId((prev) => (prev === lineId ? null : lineId));
            return;
        }

        const isCurrentlyVisible = filteredStatementLines.some((l) => l.id === lineId);
        if (!isCurrentlyVisible) {
            setMatchFilter('all');
            setSearch('');
            setPendingScrollTarget({ type: 'statement', id: lineId });
        } else {
            const row = document.querySelector(`[data-statement-line-id="${lineId}"]`);
            if (row && typeof row.scrollIntoView === 'function') {
                row.scrollIntoView({ behavior: 'smooth', block: 'center' });
            }
        }
        if (readOnly || matchedStatementIds.has(lineId)) return;
        setSelectedStatementId((prev) => (prev === lineId ? null : lineId));
    };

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

    const visibleBoundingBoxes = useMemo(() => {
        const visibleIds = new Set(filteredStatementLines.map((l) => l.id));
        return boundingBoxes.filter((b) => visibleIds.has(b.statementLineId));
    }, [boundingBoxes, filteredStatementLines]);

    const unboxedStatementLines = useMemo(
        () => reconciliation.statement_lines.filter((line) => !boxedStatementIds.has(line.id)),
        [reconciliation.statement_lines, boxedStatementIds],
    );

    const unboxedMatchedCount = useMemo(
        () => unboxedStatementLines.filter((line) => matchedStatementIds.has(line.id)).length,
        [unboxedStatementLines, matchedStatementIds],
    );

    const unboxedFilteredStatementLines = useMemo(
        () => filteredStatementLines.filter((line) => !boxedStatementIds.has(line.id)),
        [filteredStatementLines, boxedStatementIds],
    );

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

    const jsonMutation = async (url: string, method: 'POST' | 'DELETE', body?: unknown) => {
        const res = await fetch(url, {
            method,
            credentials: 'same-origin',
            headers: {
                Accept: 'application/json',
                ...(body !== undefined ? { 'Content-Type': 'application/json' } : {}),
                ...getCsrfHeaders(),
            },
            ...(body !== undefined ? { body: JSON.stringify(body) } : {}),
        });
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        router.reload({ preserveUrl: true });
    };

    const handleMatchPair = async (statementLineId: string, journalLineId: string) => {
        if (readOnly) return;
        const sl = reconciliation.statement_lines.find((l) => l.id === statementLineId);
        const ll = reconciliation.ledger_lines.find((l) => l.journal_line_id === journalLineId);
        if (!sl || !ll) return;
        if (
            matchedLedgerIds.has(journalLineId) ||
            matchedStatementIds.has(statementLineId) ||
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
        try {
            await jsonMutation(
                workspacePath(slug, `/reconciliations/${reconciliation.id}/statement-lines/${sl.id}/match`),
                'POST',
                { journal_line_ids: [ll.journal_line_id] },
            );
            setSelectedStatementId(null);
            setReconcileTargetLedgerId(null);
            setMatchingLineId(sl.id);
            showToast('Lines matched & cleared', { icon: 'success' });
        } catch {
            showToast('Could not create reconciliation match', { icon: 'error' });
        } finally {
            setIsBusy(false);
        }
    };

    const handleMatchWithSelected = async (journalLineId: string) => {
        if (!selectedStatementId) return;
        await handleMatchPair(selectedStatementId, journalLineId);
    };

    const handleReconcileFromBbox = async (statementLineId: string) => {
        if (!reconcileTargetLedgerId) return;
        await handleMatchPair(statementLineId, reconcileTargetLedgerId);
    };

    const handleSelectLedgerForReconcile = (journalLineId: string | null) => {
        setSelectedStatementId(null);
        setReconcileTargetLedgerId(journalLineId);
        if (!journalLineId) return;
        const ll = reconciliation.ledger_lines.find((l) => l.journal_line_id === journalLineId);
        if (!ll) return;
        const minor = getCurrencyMeta(currency).minorUnits;
        const targetMinor = safeMoneyToMinorUnits(ll.signed_amount, minor);
        const matchingBox = boundingBoxes.find((b) => {
            if (b.status !== 'unmatched') return false;
            const sl = statementLineById.get(b.statementLineId);
            return sl && safeMoneyToMinorUnits(sl.amount, minor) === targetMinor;
        });
        if (matchingBox) {
            const isBoxVisible = visibleBoundingBoxes.some((b) => b.statementLineId === matchingBox.statementLineId);
            if (!isBoxVisible) {
                if (search.trim()) setSearch('');
                if (matchFilter === 'matched') setMatchFilter('all');
            }
            const targetPage = matchingBox.page + 1;
            if (targetPage >= 1 && targetPage <= statementPageCount) {
                setStatementPage(targetPage);
            }
        }
    };

    const handleUnmatch = async (matchId: string) => {
        if (readOnly) return;
        const match = reconciliation.matches.find((m) => m.id === matchId);
        if (!match) return;
        setIsBusy(true);
        try {
            await jsonMutation(
                workspacePath(
                    slug,
                    `/reconciliations/${reconciliation.id}/statement-lines/${match.statement_line_id}/match`,
                ),
                'DELETE',
            );
            showToast('Match removed', { icon: 'success' });
        } catch {
            showToast('Could not remove match', { icon: 'error' });
        } finally {
            setIsBusy(false);
        }
    };

    const handleToggleIgnore = async (statementLineId: string, ignored: boolean) => {
        if (readOnly) return;
        setIsBusy(true);
        try {
            await jsonMutation(
                workspacePath(slug, `/reconciliations/${reconciliation.id}/statement-lines/${statementLineId}/ignore`),
                'POST',
                { ignored },
            );
            if (ignored && selectedStatementId === statementLineId) {
                setSelectedStatementId(null);
            }
            showToast(ignored ? 'Statement line ignored' : 'Statement line restored', { icon: 'info' });
        } catch {
            showToast('Could not update statement line status', { icon: 'error' });
        } finally {
            setIsBusy(false);
        }
    };

    const handleImportCsv = async (rows: ParsedStatementCsvRow[]) => {
        if (readOnly) return;
        setIsBusy(true);
        try {
            await jsonMutation(workspacePath(slug, `/reconciliations/${reconciliation.id}/statement-lines`), 'POST', {
                lines: rows.map((r) => ({ ...r })),
            });
            setImportOpen(false);
            showToast(`Imported ${rows.length} statement lines`, { icon: 'success' });
        } catch {
            showToast('Could not import statement lines', { icon: 'error' });
        } finally {
            setIsBusy(false);
        }
    };

    const handleUploadStatement = async (file: File) => {
        if (readOnly) return;
        setIsBusy(true);
        try {
            const formData = new FormData();
            formData.append('file', file);
            const res = await fetch(workspacePath(slug, `/reconciliations/${reconciliation.id}/statement-document`), {
                method: 'POST',
                credentials: 'same-origin',
                headers: {
                    Accept: 'application/json',
                    ...getCsrfHeaders(),
                },
                body: formData,
            });
            if (!res.ok) {
                let message = `Could not upload statement (${res.status})`;
                try {
                    const data = (await res.json()) as { message?: string; error?: string };
                    if (data.message || data.error) message = data.message ?? data.error ?? message;
                } catch {
                    // ignore non-JSON error body
                }
                showToast(message, { icon: 'error' });
                return;
            }
            setStatementPage(1);
            router.reload();
            showToast('Bank statement uploaded', { icon: 'success' });
        } catch {
            showToast('Could not upload bank statement', { icon: 'error' });
        } finally {
            setIsBusy(false);
        }
    };

    const handleRemoveStatement = async (clearLines: boolean) => {
        if (readOnly) return;
        setIsBusy(true);
        try {
            const suffix = clearLines ? '?clear_lines=true' : '';
            await jsonMutation(
                workspacePath(slug, `/reconciliations/${reconciliation.id}/statement-document${suffix}`),
                'DELETE',
            );
            setStatementPage(1);
            showToast(clearLines ? 'Statement and unmatched lines removed' : 'Statement document removed', {
                icon: 'info',
            });
        } catch {
            showToast('Could not remove statement document', { icon: 'error' });
        } finally {
            setIsBusy(false);
        }
    };

    const handleReconfigure = async (payload: ReconfigureReconciliationPayload) => {
        if (readOnly) return;
        setIsBusy(true);
        try {
            const res = await fetch(workspacePath(slug, `/reconciliations/${reconciliation.id}`), {
                method: 'PATCH',
                credentials: 'same-origin',
                headers: {
                    'Content-Type': 'application/json',
                    Accept: 'application/json',
                    ...getCsrfHeaders(),
                },
                body: JSON.stringify(payload),
            });
            if (!res.ok) {
                let message = `Could not update configuration (${res.status})`;
                try {
                    const data = (await res.json()) as { message?: string; error?: string };
                    if (data.message || data.error) message = data.message ?? data.error ?? message;
                } catch {
                    // ignore non-JSON error body
                }
                showToast(message, { icon: 'error' });
                return;
            }
            setReconfigureOpen(false);
            router.reload();
            showToast('Reconciliation configuration updated', { icon: 'success' });
        } catch {
            showToast('Could not update reconciliation configuration', { icon: 'error' });
        } finally {
            setIsBusy(false);
        }
    };

    const handleAddComment = async (body: string, statementLineId: string | null): Promise<boolean> => {
        if (!allowReconcile) return false;
        setIsBusy(true);
        try {
            await jsonMutation(workspacePath(slug, `/reconciliations/${reconciliation.id}/comments`), 'POST', {
                body,
                statement_line_id: statementLineId,
            });
            showToast('Note posted', { icon: 'success' });
            return true;
        } catch {
            showToast('Could not post note', { icon: 'error' });
            return false;
        } finally {
            setIsBusy(false);
        }
    };

    const handleDeleteComment = async (commentId: string) => {
        if (!allowReconcile) return;
        setIsBusy(true);
        try {
            await jsonMutation(
                workspacePath(slug, `/reconciliations/${reconciliation.id}/comments/${commentId}`),
                'DELETE',
            );
            showToast('Note deleted', { icon: 'info' });
        } catch {
            showToast('Could not delete note', { icon: 'error' });
        } finally {
            setIsBusy(false);
        }
    };

    const handleFinalize = async () => {
        if (readOnly || !summary.isBalanced) return;
        setIsBusy(true);
        try {
            await jsonMutation(workspacePath(slug, `/reconciliations/${reconciliation.id}/finalize`), 'POST', {});
            setFinalizeOpen(false);
            showToast('Reconciliation finalized', { icon: 'success' });
        } catch {
            showToast('Could not finalize reconciliation', { icon: 'error' });
        } finally {
            setIsBusy(false);
        }
    };

    const handleReopen = async (e: React.FormEvent) => {
        e.preventDefault();
        if (!allowReopen || reconciliation.status !== 'completed' || !reopenReason.trim()) return;
        setIsBusy(true);
        try {
            await jsonMutation(workspacePath(slug, `/reconciliations/${reconciliation.id}/reopen`), 'POST', {
                reason: reopenReason.trim(),
            });
            setReopenOpen(false);
            setReopenReason('');
            showToast('Reconciliation reopened', { icon: 'info' });
        } catch {
            showToast('Could not reopen reconciliation', { icon: 'error' });
        } finally {
            setIsBusy(false);
        }
    };

    return (
        <AppLayout>
            <Head title={`Reconcile · ${reconciliation.financial_account_name}`} />
            <div className="min-h-dvh bg-[linear-gradient(135deg,var(--color-app-bg-start)_0%,var(--color-app-bg-mid)_50%,var(--color-app-bg-end)_100%)] p-4 sm:p-5">
                <div className="mx-auto max-w-[1680px] space-y-4">
                    {/* Top Nav */}
                    <div className="flex flex-wrap items-center justify-between gap-2.5">
                        <Link
                            href={workspacePath(slug, '/reconciliations')}
                            className="inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap text-sm font-medium text-[var(--color-app-text-navy)] hover:text-[var(--color-app-header-teal)] dark:text-slate-200"
                        >
                            <ArrowLeft className="h-4 w-4 shrink-0" />
                            Back to Reconciliations
                        </Link>

                        <div className="flex flex-wrap items-center gap-2">
                            <button
                                type="button"
                                onClick={() => setShowLeftPanel((v) => !v)}
                                className={`inline-flex shrink-0 cursor-pointer items-center gap-1.5 rounded-xl border px-3 py-2 text-xs font-semibold whitespace-nowrap shadow-xs transition-colors ${
                                    showLeftPanel
                                        ? 'border-[var(--color-app-header-teal)]/50 bg-teal-50/90 text-[var(--color-app-header-teal)] dark:bg-teal-950/50 dark:text-teal-300'
                                        : 'border-slate-200 bg-white/90 text-slate-600 hover:bg-white dark:border-slate-700 dark:bg-slate-800 dark:text-slate-300'
                                }`}
                            >
                                <PanelLeft className="h-3.5 w-3.5 shrink-0" />
                                Statement
                            </button>
                            <button
                                type="button"
                                onClick={() => setShowRightPanel((v) => !v)}
                                className={`inline-flex shrink-0 cursor-pointer items-center gap-1.5 rounded-xl border px-3 py-2 text-xs font-semibold whitespace-nowrap shadow-xs transition-colors ${
                                    showRightPanel
                                        ? 'border-[var(--color-app-header-teal)]/50 bg-teal-50/90 text-[var(--color-app-header-teal)] dark:bg-teal-950/50 dark:text-teal-300'
                                        : 'border-slate-200 bg-white/90 text-slate-600 hover:bg-white dark:border-slate-700 dark:bg-slate-800 dark:text-slate-300'
                                }`}
                            >
                                <PanelRight className="h-3.5 w-3.5 shrink-0" />
                                Sidebar
                            </button>
                            {!readOnly && (
                                <button
                                    type="button"
                                    disabled={isBusy}
                                    onClick={() => setReconfigureOpen(true)}
                                    data-reconfigure-recon-button
                                    className="inline-flex shrink-0 cursor-pointer items-center gap-1.5 rounded-xl border border-slate-200 bg-white/90 px-3 py-2 text-xs font-semibold whitespace-nowrap text-slate-700 shadow-xs hover:bg-white dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
                                >
                                    <SlidersHorizontal className="h-3.5 w-3.5 shrink-0 text-[var(--color-app-header-teal)]" />
                                    Reconfigure
                                </button>
                            )}
                            {!readOnly && (
                                <button
                                    type="button"
                                    disabled={isBusy}
                                    onClick={() => setImportOpen(true)}
                                    className="inline-flex shrink-0 cursor-pointer items-center gap-1.5 rounded-xl border border-slate-200 bg-white/90 px-3.5 py-2 text-xs font-semibold whitespace-nowrap text-slate-700 shadow-xs hover:bg-white dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
                                >
                                    <Upload className="h-3.5 w-3.5 shrink-0 text-[var(--color-app-header-teal)]" />
                                    Import Statement CSV
                                </button>
                            )}
                            {!readOnly && (
                                <button
                                    type="button"
                                    disabled={isBusy || !summary.isBalanced}
                                    onClick={() => setFinalizeOpen(true)}
                                    className="inline-flex shrink-0 cursor-pointer items-center gap-1.5 rounded-xl bg-[var(--color-app-header-teal)] px-4 py-2 text-sm font-semibold whitespace-nowrap text-white shadow-sm hover:bg-[#248f82] disabled:cursor-not-allowed disabled:opacity-50"
                                >
                                    <CheckCircle2 className="h-4 w-4 shrink-0" />
                                    Finalize Reconciliation
                                </button>
                            )}
                            {reconciliation.status === 'completed' && allowReopen && (
                                <button
                                    type="button"
                                    disabled={isBusy}
                                    onClick={() => setReopenOpen(true)}
                                    className="inline-flex shrink-0 cursor-pointer items-center gap-1.5 rounded-xl border border-amber-300 bg-amber-50 px-3.5 py-2 text-xs font-semibold whitespace-nowrap text-amber-800 shadow-xs hover:bg-amber-100 disabled:opacity-50 dark:border-amber-700/60 dark:bg-amber-950/40 dark:text-amber-200"
                                >
                                    <RotateCcw className="h-3.5 w-3.5 shrink-0" />
                                    Reopen Reconciliation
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

                        <div className="flex flex-wrap items-center gap-2">
                            {(search || matchFilter !== 'all') && (
                                <button
                                    type="button"
                                    onClick={() => {
                                        setSearch('');
                                        setMatchFilter('all');
                                    }}
                                    className="cursor-pointer rounded-lg px-2 py-1 text-xs font-semibold text-[var(--color-app-header-teal)] hover:bg-teal-50 dark:text-teal-300 dark:hover:bg-teal-950/40"
                                >
                                    Clear
                                </button>
                            )}

                            {/* Clickable Matched / Unmatched status counters */}
                            <button
                                type="button"
                                title="Filter matched entries"
                                onClick={() => setMatchFilter((prev) => (prev === 'matched' ? 'all' : 'matched'))}
                                className={`inline-flex cursor-pointer items-center gap-1.5 rounded-lg border px-2.5 py-1 text-xs font-semibold transition-colors ${
                                    matchFilter === 'matched'
                                        ? 'border-emerald-500 bg-emerald-50 text-emerald-700 ring-1 ring-emerald-500/30 dark:bg-emerald-950/50 dark:text-emerald-300'
                                        : 'border-transparent bg-emerald-50/70 text-emerald-700 hover:border-emerald-300 dark:bg-emerald-950/30 dark:text-emerald-400'
                                }`}
                            >
                                <ShieldCheck className="h-3.5 w-3.5" />
                                <span className="tabular-figures">{matchedLedgerIds.size}</span>
                            </button>

                            <button
                                type="button"
                                title="Filter unmatched entries"
                                onClick={() => setMatchFilter((prev) => (prev === 'unmatched' ? 'all' : 'unmatched'))}
                                className={`inline-flex cursor-pointer items-center gap-1.5 rounded-lg border px-2.5 py-1 text-xs font-semibold transition-colors ${
                                    matchFilter === 'unmatched'
                                        ? 'border-amber-500 bg-amber-50 text-amber-800 ring-1 ring-amber-500/30 dark:bg-amber-950/50 dark:text-amber-300'
                                        : 'border-transparent bg-amber-50/70 text-amber-700 hover:border-amber-300 dark:bg-amber-950/30 dark:text-amber-400'
                                }`}
                            >
                                <Clock className="h-3.5 w-3.5" />
                                <span className="tabular-figures">{unmatchedLedgerCount}</span>
                            </button>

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

                            {!readOnly && (
                                <Link
                                    href={workspacePath(slug, '/transactions/create')}
                                    className="inline-flex items-center gap-1.5 rounded-xl bg-[var(--color-app-header-teal)] px-3 py-1.5 text-xs font-semibold text-white shadow-2xs hover:bg-[#248f82]"
                                >
                                    <Plus className="h-3.5 w-3.5" />
                                    New Transaction
                                </Link>
                            )}
                        </div>
                    </div>

                    {/* Three-Column Reconciliation Workspace */}
                    <div
                        className={`grid grid-cols-1 items-start gap-3 2xl:gap-4 ${
                            showLeftPanel && showRightPanel
                                ? 'xl:grid-cols-[minmax(0,1fr)_minmax(0,1.2fr)_268px] 2xl:grid-cols-[minmax(360px,1fr)_minmax(440px,1.25fr)_310px]'
                                : showLeftPanel
                                  ? 'lg:grid-cols-[minmax(0,1fr)_minmax(0,1.3fr)] 2xl:grid-cols-[minmax(360px,1fr)_minmax(460px,1.4fr)]'
                                  : showRightPanel
                                    ? 'xl:grid-cols-[minmax(0,1fr)_268px] 2xl:grid-cols-[minmax(0,1fr)_310px]'
                                    : ''
                        }`}
                    >
                        {/* Left Column: Statement Snapshot + Bounding Boxes */}
                        {showLeftPanel && (
                            <div className="h-[70vh] min-w-0 xl:sticky xl:top-4 xl:h-[calc(100dvh-2rem)]">
                                <ReconciliationDocumentViewer
                                    imageUrl={reconciliation.statement_preview_image_url ?? null}
                                    imageUrls={reconciliation.statement_page_image_urls}
                                    documentUrl={reconciliation.statement_document_url}
                                    boundingBoxes={visibleBoundingBoxes}
                                    activeLineId={activeStatementLineId}
                                    selectedLineId={selectedStatementId}
                                    currentPage={statementPage}
                                    totalPages={statementPageCount}
                                    readOnly={readOnly}
                                    isBusy={isBusy}
                                    reconcileMode={Boolean(reconcileTargetLedgerId)}
                                    matchingLineId={matchingLineId}
                                    matchCandidateByLineId={matchCandidateByLineId}
                                    onPageChange={setStatementPage}
                                    onLineHover={handleHoverFromViewer}
                                    onLineSelect={(lineId) => {
                                        setReconcileTargetLedgerId(null);
                                        handleSelectFromViewer(lineId);
                                    }}
                                    onReconcileSelect={(lineId) => void handleReconcileFromBbox(lineId)}
                                    onQuickMatchFromBbox={(slId, jlId) => void handleMatchPair(slId, jlId)}
                                    onCreateFromBbox={() => router.visit(workspacePath(slug, '/transactions/create'))}
                                    onUploadStatement={(file) => void handleUploadStatement(file)}
                                    onRemoveStatement={(clearLines) => void handleRemoveStatement(clearLines)}
                                    onOpenImportCsv={() => setImportOpen(true)}
                                />
                            </div>
                        )}

                        {/* Center Column: Journal Entries (matched directly against left Statement bounding boxes) */}
                        <div className="max-h-[70vh] min-w-0 space-y-3 overflow-y-auto pr-1 xl:max-h-[calc(100dvh-2rem)]">
                            {hasStatementSnapshot && selectedStatementLine && !readOnly && (
                                <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-[var(--color-app-header-teal)]/40 bg-teal-50/90 px-3.5 py-2.5 text-xs dark:bg-teal-950/50">
                                    <div className="min-w-0">
                                        <span className="font-semibold text-[var(--color-app-header-teal)] dark:text-teal-300">
                                            {selectedStatementLine.status === 'ignored'
                                                ? 'Ignored statement line: '
                                                : 'Select a Journal Entry to match: '}
                                        </span>
                                        <span className="font-medium text-slate-900 dark:text-slate-100">
                                            {selectedStatementLine.description}
                                        </span>{' '}
                                        <span className="tabular-figures font-mono font-semibold text-slate-700 dark:text-slate-200">
                                            ({formatMoney(selectedStatementLine.amount, currency)})
                                        </span>
                                    </div>
                                    <div className="flex items-center gap-2">
                                        {selectedStatementLine.status === 'ignored' ? (
                                            <button
                                                type="button"
                                                onClick={() => {
                                                    void handleToggleIgnore(selectedStatementLine.id, false);
                                                    setSelectedStatementId(null);
                                                }}
                                                className="cursor-pointer rounded-md border border-[var(--color-app-header-teal)]/50 bg-white px-2 py-1 text-[11px] font-semibold text-[var(--color-app-header-teal)] hover:bg-teal-50 dark:bg-slate-800 dark:text-teal-300"
                                            >
                                                Restore line
                                            </button>
                                        ) : (
                                            <button
                                                type="button"
                                                onClick={() => {
                                                    void handleToggleIgnore(selectedStatementLine.id, true);
                                                    setSelectedStatementId(null);
                                                }}
                                                className="cursor-pointer rounded-md border border-slate-300 bg-white px-2 py-1 text-[11px] font-semibold text-slate-700 hover:bg-slate-50 dark:border-slate-600 dark:bg-slate-800 dark:text-slate-200"
                                            >
                                                Ignore line
                                            </button>
                                        )}
                                        <button
                                            type="button"
                                            onClick={() => setSelectedStatementId(null)}
                                            className="cursor-pointer rounded-md px-2 py-1 text-[11px] font-semibold text-slate-500 hover:text-slate-800 dark:text-slate-400 dark:hover:text-slate-200"
                                        >
                                            Cancel
                                        </button>
                                    </div>
                                </div>
                            )}

                            {hasStatementSnapshot && reconcileTargetLedgerLine && !readOnly && (
                                <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-cyan-300 bg-cyan-50/90 px-3.5 py-2.5 text-xs dark:border-cyan-700/60 dark:bg-cyan-950/50">
                                    <div className="min-w-0">
                                        <span className="font-semibold text-cyan-800 dark:text-cyan-300">
                                            Reconciling {reconcileTargetLedgerLine.entry_number}:{' '}
                                        </span>
                                        <span className="font-medium text-slate-900 dark:text-slate-100">
                                            {reconcileTargetLedgerLine.description}
                                        </span>{' '}
                                        <span className="tabular-figures font-mono font-semibold text-slate-700 dark:text-slate-200">
                                            ({formatMoney(reconcileTargetLedgerLine.signed_amount, currency)})
                                        </span>
                                        <span className="ml-1.5 text-cyan-700 dark:text-cyan-300">
                                            — click an unmatched box on the left statement.
                                        </span>
                                    </div>
                                    <button
                                        type="button"
                                        onClick={() => setReconcileTargetLedgerId(null)}
                                        className="cursor-pointer rounded-md px-2 py-1 text-[11px] font-semibold text-cyan-800 hover:bg-cyan-100 dark:text-cyan-200 dark:hover:bg-cyan-900/50"
                                    >
                                        Cancel
                                    </button>
                                </div>
                            )}

                            {hasStatementSnapshot ? (
                                <>
                                    <LedgerTransactionsList
                                        slug={slug}
                                        lines={filteredLedgerLines}
                                        matches={reconciliation.matches}
                                        currency={currency}
                                        totalCount={reconciliation.ledger_lines.length}
                                        selectedStatementId={
                                            selectedStatementLine?.status === 'ignored' ? null : selectedStatementId
                                        }
                                        reconcileTargetLedgerId={reconcileTargetLedgerId}
                                        hoveredMatchId={hoveredMatchId}
                                        readOnly={readOnly}
                                        onMatchWithSelected={(jlId) => void handleMatchWithSelected(jlId)}
                                        onSelectLedgerForReconcile={handleSelectLedgerForReconcile}
                                        onHoverMatch={(id) => {
                                            setHoverSource(id ? 'ledger' : null);
                                            setHoveredMatchId(id);
                                        }}
                                        onUnmatch={(matchId) => void handleUnmatch(matchId)}
                                    />
                                    {unboxedFilteredStatementLines.length > 0 && (
                                        <StatementLinesList
                                            lines={unboxedFilteredStatementLines}
                                            matches={reconciliation.matches}
                                            currency={currency}
                                            totalCount={unboxedStatementLines.length}
                                            matchedCount={unboxedMatchedCount}
                                            selectedStatementId={selectedStatementId}
                                            hoveredStatementLineId={activeStatementLineId}
                                            hoveredMatchId={hoveredMatchId}
                                            readOnly={readOnly}
                                            onSelect={(id) =>
                                                setSelectedStatementId((prev) => (prev === id ? null : id))
                                            }
                                            onHoverStatementLine={(id) => {
                                                setHoverSource(id ? 'statement' : null);
                                                setHoveredStatementLineId(id);
                                            }}
                                            onHoverMatch={(id) => {
                                                if (id) setHoverSource('statement');
                                                setHoveredMatchId(id);
                                            }}
                                            onUnmatch={(matchId) => void handleUnmatch(matchId)}
                                            onToggleIgnore={(lineId, ignored) =>
                                                void handleToggleIgnore(lineId, ignored)
                                            }
                                        />
                                    )}
                                </>
                            ) : (
                                <div
                                    className={`grid grid-cols-1 gap-4 ${
                                        !showLeftPanel && !showRightPanel ? 'lg:grid-cols-2' : ''
                                    }`}
                                >
                                    <StatementLinesList
                                        lines={filteredStatementLines}
                                        matches={reconciliation.matches}
                                        currency={currency}
                                        totalCount={reconciliation.statement_lines.length}
                                        selectedStatementId={selectedStatementId}
                                        hoveredStatementLineId={activeStatementLineId}
                                        hoveredMatchId={hoveredMatchId}
                                        readOnly={readOnly}
                                        onSelect={(id) => setSelectedStatementId((prev) => (prev === id ? null : id))}
                                        onHoverStatementLine={(id) => {
                                            setHoverSource(id ? 'statement' : null);
                                            setHoveredStatementLineId(id);
                                        }}
                                        onHoverMatch={(id) => {
                                            if (id) setHoverSource('statement');
                                            setHoveredMatchId(id);
                                        }}
                                        onUnmatch={(matchId) => void handleUnmatch(matchId)}
                                        onToggleIgnore={(lineId, ignored) => void handleToggleIgnore(lineId, ignored)}
                                    />
                                    <LedgerTransactionsList
                                        slug={slug}
                                        lines={filteredLedgerLines}
                                        matches={reconciliation.matches}
                                        currency={currency}
                                        totalCount={reconciliation.ledger_lines.length}
                                        selectedStatementId={selectedStatementId}
                                        hoveredMatchId={hoveredMatchId}
                                        readOnly={readOnly}
                                        onMatchWithSelected={(jlId) => void handleMatchWithSelected(jlId)}
                                        onHoverMatch={(id) => {
                                            setHoverSource(id ? 'ledger' : null);
                                            setHoveredMatchId(id);
                                        }}
                                        onUnmatch={(matchId) => void handleUnmatch(matchId)}
                                    />
                                </div>
                            )}
                        </div>

                        {/* Right Column: Reconciliation Sidebar (Summary / Flags / Activity) */}
                        {showRightPanel && (
                            <div className="min-w-0 xl:sticky xl:top-4 xl:max-h-[calc(100dvh-2rem)]">
                                <ReconciliationSidebar
                                    slug={slug}
                                    reconciliation={reconciliation}
                                    summary={summary}
                                    currency={currency}
                                    readOnly={readOnly}
                                    allowReopen={allowReopen}
                                    allowComment={allowReconcile}
                                    canDeleteAnyComment={canDeleteAnyComment}
                                    currentUserId={auth?.user?.id ?? null}
                                    comments={comments}
                                    isBusy={isBusy}
                                    matchCandidateByLineId={matchCandidateByLineId}
                                    onFocusStatementLine={handleSelectFromViewer}
                                    onHoverStatementLine={handleHoverFromSidebar}
                                    onQuickMatch={(slId, jlId) => void handleMatchPair(slId, jlId)}
                                    onToggleIgnore={(lineId, ignored) => void handleToggleIgnore(lineId, ignored)}
                                    onAddComment={(body, lineId) => handleAddComment(body, lineId)}
                                    onDeleteComment={(commentId) => handleDeleteComment(commentId)}
                                    onOpenImportCsv={() => setImportOpen(true)}
                                    onOpenFinalize={() => setFinalizeOpen(true)}
                                    onOpenReopen={() => setReopenOpen(true)}
                                />
                            </div>
                        )}
                    </div>
                </div>
            </div>

            <ImportStatementCsvModal
                open={importOpen}
                onClose={() => setImportOpen(false)}
                onImport={(rows) => void handleImportCsv(rows)}
                isBusy={isBusy}
            />

            <ReconfigureReconciliationModal
                open={reconfigureOpen}
                onClose={() => setReconfigureOpen(false)}
                onSave={(payload) => handleReconfigure(payload)}
                initialStartDate={reconciliation.statement_start_date}
                initialEndDate={reconciliation.statement_end_date}
                initialBeginningBalance={reconciliation.opening_balance}
                initialEndingBalance={reconciliation.statement_ending_balance}
                currency={currency}
                isBusy={isBusy}
            />

            <ConfirmModal
                open={finalizeOpen}
                onCancel={() => setFinalizeOpen(false)}
                onConfirm={() => void handleFinalize()}
                title="Finalize reconciliation?"
                message="Finalizing locks all cleared journal lines against voiding or amendment until the reconciliation is reopened."
                confirmLabel="Finalize Reconciliation"
                isLoading={isBusy}
            />

            <Modal
                open={reopenOpen}
                onClose={() => setReopenOpen(false)}
                title="Reopen Finalized Reconciliation"
                description="Provide an audit reason for reopening this finalized reconciliation."
                size="sm"
                footer={
                    <>
                        <button
                            type="button"
                            onClick={() => setReopenOpen(false)}
                            className="cursor-pointer rounded-lg border border-slate-200 px-4 py-2 text-sm font-medium text-slate-700 hover:bg-slate-50 dark:border-slate-700 dark:text-slate-300"
                        >
                            Cancel
                        </button>
                        <button
                            type="button"
                            disabled={isBusy || !reopenReason.trim()}
                            onClick={(e) => void handleReopen(e)}
                            className="cursor-pointer rounded-lg bg-amber-600 px-4 py-2 text-sm font-semibold text-white hover:bg-amber-700 disabled:opacity-50"
                        >
                            {isBusy ? 'Reopening…' : 'Reopen Reconciliation'}
                        </button>
                    </>
                }
            >
                <form onSubmit={(e) => void handleReopen(e)} className="space-y-4">
                    <div>
                        <label htmlFor="recon-reopen-reason" className={labelClass}>
                            Audit Reason *
                        </label>
                        <textarea
                            id="recon-reopen-reason"
                            rows={3}
                            required
                            value={reopenReason}
                            onChange={(e) => setReopenReason(e.target.value)}
                            placeholder="e.g. Late bank fee adjustment discovered on statement"
                            className={inputClass}
                        />
                    </div>
                </form>
            </Modal>
        </AppLayout>
    );
}
