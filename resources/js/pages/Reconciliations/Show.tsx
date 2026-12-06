import { Head, Link, router, usePage } from '@inertiajs/react';
import {
    ArrowLeft,
    CheckCircle2,
    ChevronRight,
    MoreHorizontal,
    PanelLeft,
    PanelRight,
    RotateCcw,
    SlidersHorizontal,
    Upload,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
    canPairLines,
    computeReconciliationSummary,
    type ParsedStatementCsvRow,
} from '@/components/reconciliations/helpers';
import { ImportStatementCsvModal } from '@/components/reconciliations/ImportStatementCsvModal';
import { LedgerTransactionsList } from '@/components/reconciliations/LedgerTransactionsList';
import {
    ReconciliationDocumentViewer,
    type BboxMatchCandidate,
    type StatementBoundingBox,
} from '@/components/reconciliations/ReconciliationDocumentViewer';
import ReconciliationMatchPanel from '@/components/reconciliations/ReconciliationMatchPanel';
import ReconciliationReviewStep from '@/components/reconciliations/ReconciliationReviewStep';
import ReconciliationStatementDetailsPanel from '@/components/reconciliations/ReconciliationStatementDetailsPanel';
import ReconciliationStepperBar, {
    type ReconciliationStep,
} from '@/components/reconciliations/ReconciliationStepperBar';
import {
    ReconfigureReconciliationModal,
    type ReconfigureReconciliationPayload,
} from '@/components/reconciliations/ReconfigureReconciliationModal';
import ReconJournalWorkbench, { type JournalFilterTab } from '@/components/reconciliations/ReconJournalWorkbench';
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
    type AutoMatchResult,
    type MatchSuggestion,
    type ReconciliationCommentItem,
    type ReconciliationDetail,
    type SharedProps,
    type StatementLineItem,
    type SuggestedTransactionPrefill,
} from '@/types/books';

interface ReconciliationsShowProps {
    reconciliation: ReconciliationDetail;
    comments?: ReconciliationCommentItem[];
}

function formatPeriodLabel(start: string, end: string): string {
    if (!start || !end) return `${start} – ${end}`;
    try {
        const s = new Date(`${start}T00:00:00`);
        const e = new Date(`${end}T00:00:00`);
        if (Number.isNaN(s.getTime()) || Number.isNaN(e.getTime())) return `${start} – ${end}`;
        const sameMonth = s.getFullYear() === e.getFullYear() && s.getMonth() === e.getMonth();
        const monthShort = e.toLocaleString('en-US', { month: 'short' });
        if (sameMonth) {
            return `${String(s.getDate()).padStart(2, '0')}–${String(e.getDate()).padStart(2, '0')} ${monthShort} ${e.getFullYear()}`;
        }
        const startMonth = s.toLocaleString('en-US', { month: 'short' });
        return `${String(s.getDate()).padStart(2, '0')} ${startMonth} – ${String(e.getDate()).padStart(2, '0')} ${monthShort} ${e.getFullYear()}`;
    } catch {
        return `${start} – ${end}`;
    }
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

    const hasStatementSnapshot = Boolean(
        reconciliation.statement_preview_image_url ||
        (reconciliation.statement_page_image_urls && reconciliation.statement_page_image_urls.length > 0),
    );
    const statementConfirmed = hasStatementSnapshot || reconciliation.statement_lines.length > 0;

    // Smart default step: Step 3 if finalized, Step 2 if statement already confirmed, else Step 1
    const [step, setStep] = useState<ReconciliationStep>(() => {
        if (reconciliation.status === 'completed') return 3;
        if (statementConfirmed) return 2;
        return 1;
    });

    const [selectedStatementId, setSelectedStatementId] = useState<string | null>(null);
    const [chosenLedgerLineId, setChosenLedgerLineId] = useState<string | null>(null);
    const [reconcileTargetLedgerId, setReconcileTargetLedgerId] = useState<string | null>(null);
    const [matchingLineId, setMatchingLineId] = useState<string | null>(null);
    const [flashMatchedLedgerId, setFlashMatchedLedgerId] = useState<string | null>(null);
    const [hoveredStatementLineId, setHoveredStatementLineId] = useState<string | null>(null);
    const [hoveredLedgerLineId, setHoveredLedgerLineId] = useState<string | null>(null);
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
    const [matchFilter, setMatchFilter] = useState<JournalFilterTab>('unmatched');
    const [menuOpen, setMenuOpen] = useState(false);
    const [importOpen, setImportOpen] = useState(false);
    const [reconfigureOpen, setReconfigureOpen] = useState(false);
    const [finalizeOpen, setFinalizeOpen] = useState(false);
    const [reopenOpen, setReopenOpen] = useState(false);
    const [reopenReason, setReopenReason] = useState('');
    const [isBusy, setIsBusy] = useState(false);

    const searchInputRef = useRef<HTMLInputElement | null>(null);
    const menuRef = useRef<HTMLDivElement | null>(null);
    const statementDetailsSaveRef = useRef<(() => Promise<boolean>) | null>(null);
    const [leaving, setLeaving] = useState(false);

    const handleSaveAndLeave = async () => {
        if (leaving) return;
        setLeaving(true);
        try {
            if (step === 1 && statementDetailsSaveRef.current) {
                const ok = await statementDetailsSaveRef.current();
                if (!ok) return;
            }
            router.visit(workspacePath(slug, '/reconciliations'));
        } finally {
            setLeaving(false);
        }
    };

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

    useEffect(() => {
        if (!menuOpen) return;
        const onClickOutside = (e: MouseEvent) => {
            if (menuRef.current && !menuRef.current.contains(e.target as Node)) {
                setMenuOpen(false);
            }
        };
        document.addEventListener('mousedown', onClickOutside);
        return () => document.removeEventListener('mousedown', onClickOutside);
    }, [menuOpen]);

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

    const matchByJournalLineId = useMemo(() => {
        const map = new Map<string, (typeof reconciliation.matches)[number]>();
        for (const m of reconciliation.matches) map.set(m.journal_line_id, m);
        return map;
    }, [reconciliation.matches]);

    const matchById = useMemo(() => {
        const map = new Map<string, (typeof reconciliation.matches)[number]>();
        for (const m of reconciliation.matches) map.set(m.id, m);
        return map;
    }, [reconciliation.matches]);

    const statementLineById = useMemo(
        () => new Map(reconciliation.statement_lines.map((l) => [l.id, l])),
        [reconciliation.statement_lines],
    );

    const ledgerLineById = useMemo(
        () => new Map(reconciliation.ledger_lines.map((l) => [l.journal_line_id, l])),
        [reconciliation.ledger_lines],
    );

    const unmatchedStatementLines = useMemo(
        () => reconciliation.statement_lines.filter((l) => l.status !== 'ignored' && !matchedStatementIds.has(l.id)),
        [reconciliation.statement_lines, matchedStatementIds],
    );

    const ignoredStatementLines = useMemo(
        () => reconciliation.statement_lines.filter((l) => l.status === 'ignored'),
        [reconciliation.statement_lines],
    );

    const boundingBoxes = useMemo<StatementBoundingBox[]>(() => {
        const byLineId = new Map<string, StatementBoundingBox>();
        for (const b of reconciliation.statement_line_bounding_boxes ?? []) {
            const sl = statementLineById.get(b.statement_line_id);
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
    }, [
        reconciliation.statement_line_bounding_boxes,
        reconciliation.statement_lines,
        statementLineById,
        matchedStatementIds,
        currency,
    ]);

    const boxedStatementIds = useMemo(() => new Set(boundingBoxes.map((b) => b.statementLineId)), [boundingBoxes]);

    const pageByLineId = useMemo(() => {
        const map = new Map<string, number>();
        for (const b of boundingBoxes) {
            map.set(b.statementLineId, b.page);
        }
        return map;
    }, [boundingBoxes]);

    const statementPageCount = Math.max(
        reconciliation.statement_page_count ?? 1,
        reconciliation.statement_page_image_urls?.length ?? 1,
    );

    // Auto-select the first unmatched statement line (and jump to its page) when entering Step 2
    useEffect(() => {
        if (step !== 2) return;
        if (selectedStatementId && statementLineById.has(selectedStatementId)) return;
        if (unmatchedStatementLines.length > 0) {
            const firstUnmatched = unmatchedStatementLines[0];
            setSelectedStatementId(firstUnmatched.id);
            setChosenLedgerLineId(null);
            const targetBox = boundingBoxes.find((b) => b.statementLineId === firstUnmatched.id);
            if (targetBox) {
                const targetPage = targetBox.page + 1;
                if (targetPage >= 1 && targetPage <= statementPageCount) {
                    setStatementPage(targetPage);
                }
            }
        }
    }, [step, selectedStatementId, statementLineById, unmatchedStatementLines, boundingBoxes, statementPageCount]);

    const selectedStatementLine = selectedStatementId ? (statementLineById.get(selectedStatementId) ?? null) : null;
    const selectedStatementIndex = useMemo(() => {
        if (!selectedStatementId) return null;
        const idx = reconciliation.statement_lines.findIndex((l) => l.id === selectedStatementId);
        return idx >= 0 ? idx : null;
    }, [reconciliation.statement_lines, selectedStatementId]);

    const reconcileTargetLedgerLine = useMemo(
        () => (reconcileTargetLedgerId ? (ledgerLineById.get(reconcileTargetLedgerId) ?? null) : null),
        [reconcileTargetLedgerId, ledgerLineById],
    );

    const matchCandidateByLineId = useMemo(() => {
        const minor = getCurrencyMeta(currency).minorUnits;
        const unmatchedLedgerByMinor = new Map<string, BboxMatchCandidate | null>();
        for (const ll of reconciliation.ledger_lines) {
            if (matchedLedgerIds.has(ll.journal_line_id)) continue;
            const key = safeMoneyToMinorUnits(ll.signed_amount, minor).toString();
            if (unmatchedLedgerByMinor.has(key)) {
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

    const serverMatchSuggestions = useMemo(
        () => reconciliation.match_suggestions ?? [],
        [reconciliation.match_suggestions],
    );

    const serverSuggestionByStatementLineId = useMemo(() => {
        const map = new Map<string, MatchSuggestion>();
        for (const s of serverMatchSuggestions) {
            if (!matchedStatementIds.has(s.statement_line_id) && !matchedLedgerIds.has(s.journal_line_id)) {
                map.set(s.statement_line_id, s);
            }
        }
        return map;
    }, [serverMatchSuggestions, matchedStatementIds, matchedLedgerIds]);

    const activeSuggestion = useMemo(() => {
        if (!selectedStatementLine || selectedStatementLine.status !== 'unmatched') return null;
        if (matchedStatementIds.has(selectedStatementLine.id)) return null;
        return serverSuggestionByStatementLineId.get(selectedStatementLine.id) ?? null;
    }, [selectedStatementLine, matchedStatementIds, serverSuggestionByStatementLineId]);

    const suggestedLedgerLineId = useMemo(() => {
        if (!selectedStatementLine || selectedStatementLine.status !== 'unmatched') return null;
        if (matchedStatementIds.has(selectedStatementLine.id)) return null;
        if (activeSuggestion) return activeSuggestion.journal_line_id;
        return matchCandidateByLineId.get(selectedStatementLine.id)?.journalLineId ?? null;
    }, [selectedStatementLine, matchedStatementIds, activeSuggestion, matchCandidateByLineId]);

    const candidateLedgerLine = useMemo(() => {
        const id = chosenLedgerLineId ?? suggestedLedgerLineId;
        if (!id || matchedLedgerIds.has(id)) return null;
        return ledgerLineById.get(id) ?? null;
    }, [chosenLedgerLineId, suggestedLedgerLineId, matchedLedgerIds, ledgerLineById]);

    const selectedMatchedRecord = selectedStatementLine
        ? (matchByStatementId.get(selectedStatementLine.id) ?? null)
        : null;
    const selectedMatchedLedgerLine = selectedMatchedRecord
        ? (ledgerLineById.get(selectedMatchedRecord.journal_line_id) ?? null)
        : null;

    const activeStatementLineId = useMemo(() => {
        if (hoveredStatementLineId) return hoveredStatementLineId;
        if (hoveredMatchId) return matchById.get(hoveredMatchId)?.statement_line_id ?? null;
        return null;
    }, [hoveredStatementLineId, hoveredMatchId, matchById]);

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

    // Keep all statement bounding boxes visible on Steps 1 & 2 so journal searches never hide statement lines.
    const visibleBoundingBoxes = boundingBoxes;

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

    // Bidirectional hover: auto-switch statement page + container-scoped smooth scroll (never scrolling outer window)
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
            setHoveredLedgerLineId(m ? m.journal_line_id : null);
        } else {
            setHoveredMatchId(null);
            setHoveredLedgerLineId(null);
        }
    };

    const handleHoverFromSidebar = (lineId: string | null) => {
        setHoverSource(lineId ? 'sidebar' : null);
        setHoveredStatementLineId(lineId);
        if (lineId) {
            const m = matchByStatementId.get(lineId);
            setHoveredMatchId(m ? m.id : null);
            setHoveredLedgerLineId(m ? m.journal_line_id : null);
        } else {
            setHoveredMatchId(null);
            setHoveredLedgerLineId(null);
        }
    };

    const handleHoverLedgerLine = (journalLineId: string | null) => {
        setHoveredLedgerLineId(journalLineId);
        if (!journalLineId) {
            setHoverSource(null);
            setHoveredMatchId(null);
            setHoveredStatementLineId(null);
            return;
        }
        const m = matchByJournalLineId.get(journalLineId);
        if (m) {
            setHoverSource('ledger');
            setHoveredMatchId(m.id);
            setHoveredStatementLineId(m.statement_line_id);
        } else {
            setHoverSource(null);
            setHoveredMatchId(null);
            setHoveredStatementLineId(null);
        }
    };

    const selectStatementLineAndJump = useCallback(
        (lineId: string) => {
            setReconcileTargetLedgerId(null);
            setChosenLedgerLineId(null);
            setSelectedStatementId(lineId);
            const targetBox = boundingBoxes.find((b) => b.statementLineId === lineId);
            if (targetBox) {
                const targetPage = targetBox.page + 1;
                if (targetPage >= 1 && targetPage <= statementPageCount) {
                    setStatementPage(targetPage);
                }
            }
            const matched = matchByStatementId.get(lineId);
            if (matched) {
                if (matchFilter === 'unmatched') {
                    setMatchFilter('all');
                }
                setPendingScrollTarget({ type: 'ledger', id: matched.journal_line_id });
            }
        },
        [boundingBoxes, statementPageCount, matchByStatementId, matchFilter],
    );

    const handleSelectFromViewer = (lineId: string) => {
        if (step !== 2) {
            setStep(2);
        }
        selectStatementLineAndJump(lineId);
    };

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

    const handleMatchPair = useCallback(
        async (statementLineId: string, journalLineId: string) => {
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

            // Pick the next unmatched statement line to auto-advance smoothly
            const nextUnmatched = unmatchedStatementLines.find((l) => l.id !== statementLineId) ?? null;

            setIsBusy(true);
            try {
                await jsonMutation(
                    workspacePath(slug, `/reconciliations/${reconciliation.id}/statement-lines/${sl.id}/match`),
                    'POST',
                    { journal_line_ids: [ll.journal_line_id] },
                );
                setReconcileTargetLedgerId(null);
                setChosenLedgerLineId(null);
                setMatchingLineId(sl.id);
                setFlashMatchedLedgerId(ll.journal_line_id);
                setTimeout(() => setFlashMatchedLedgerId(null), 900);
                if (nextUnmatched) {
                    setSelectedStatementId(nextUnmatched.id);
                    const nextBox = boundingBoxes.find((b) => b.statementLineId === nextUnmatched.id);
                    if (nextBox) {
                        const nextPage = nextBox.page + 1;
                        if (nextPage >= 1 && nextPage <= statementPageCount) {
                            setStatementPage(nextPage);
                        }
                    }
                } else {
                    setSelectedStatementId(null);
                }
                showToast('Lines matched & cleared', { icon: 'success' });
            } catch {
                showToast('Could not create reconciliation match', { icon: 'error' });
            } finally {
                setIsBusy(false);
            }
        },
        // eslint-disable-next-line react-hooks/exhaustive-deps
        [
            readOnly,
            reconciliation.statement_lines,
            reconciliation.ledger_lines,
            reconciliation.id,
            matchedLedgerIds,
            matchedStatementIds,
            currency,
            unmatchedStatementLines,
            slug,
            boundingBoxes,
            statementPageCount,
        ],
    );

    const handleMatchWithSelected = async (journalLineId: string) => {
        if (!selectedStatementId) return;
        await handleMatchPair(selectedStatementId, journalLineId);
    };

    const handleReconcileFromBbox = async (statementLineId: string) => {
        if (!reconcileTargetLedgerId) return;
        await handleMatchPair(statementLineId, reconcileTargetLedgerId);
    };

    const handleSelectLedgerInWorkbench = (journalLineId: string) => {
        const match = matchByJournalLineId.get(journalLineId);
        if (match) {
            selectStatementLineAndJump(match.statement_line_id);
            return;
        }
        if (readOnly) return;
        if (
            selectedStatementLine &&
            selectedStatementLine.status === 'unmatched' &&
            !matchedStatementIds.has(selectedStatementLine.id)
        ) {
            setReconcileTargetLedgerId(null);
            setChosenLedgerLineId(journalLineId);
            return;
        }
        // Bidirectional Reconcile Mode when no unmatched statement line is selected
        setSelectedStatementId(null);
        setChosenLedgerLineId(null);
        setReconcileTargetLedgerId((prev) => (prev === journalLineId ? null : journalLineId));
        const ll = ledgerLineById.get(journalLineId);
        if (!ll) return;
        const minor = getCurrencyMeta(currency).minorUnits;
        const targetMinor = safeMoneyToMinorUnits(ll.signed_amount, minor);
        const matchingBox = boundingBoxes.find((b) => {
            if (b.status !== 'unmatched') return false;
            const sl = statementLineById.get(b.statementLineId);
            return sl && safeMoneyToMinorUnits(sl.amount, minor) === targetMinor;
        });
        if (matchingBox) {
            if (search.trim()) setSearch('');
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
        const nextUnmatched = ignored ? (unmatchedStatementLines.find((l) => l.id !== statementLineId) ?? null) : null;
        setIsBusy(true);
        try {
            await jsonMutation(
                workspacePath(slug, `/reconciliations/${reconciliation.id}/statement-lines/${statementLineId}/ignore`),
                'POST',
                { ignored },
            );
            if (ignored && selectedStatementId === statementLineId) {
                setSelectedStatementId(nextUnmatched ? nextUnmatched.id : null);
                setChosenLedgerLineId(null);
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
                throw new Error(message);
            }
            setReconfigureOpen(false);
            router.reload();
            showToast('Reconciliation configuration updated', { icon: 'success' });
        } catch (err) {
            if (!(err instanceof Error)) {
                showToast('Could not update reconciliation configuration', { icon: 'error' });
            }
            throw err;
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

    const handleAutoMatch = async (minConfidence: 'exact' | 'high') => {
        if (readOnly || isBusy) return;
        setIsBusy(true);
        try {
            const res = await fetch(workspacePath(slug, `/reconciliations/${reconciliation.id}/auto-match`), {
                method: 'POST',
                credentials: 'same-origin',
                headers: {
                    'Content-Type': 'application/json',
                    Accept: 'application/json',
                    ...getCsrfHeaders(),
                },
                body: JSON.stringify({ min_confidence: minConfidence }),
            });
            if (!res.ok) {
                const payload = (await res.json().catch(() => null)) as { error?: string; message?: string } | null;
                throw new Error(payload?.error || payload?.message || `HTTP ${res.status}`);
            }
            const result = (await res.json()) as AutoMatchResult;
            setReconcileTargetLedgerId(null);
            setChosenLedgerLineId(null);
            setSelectedStatementId(null);
            if (result.matched_count > 0) {
                showToast(
                    `Auto-matched ${result.matched_count} ${result.matched_count === 1 ? 'line' : 'lines'}${
                        result.skipped_count > 0 ? ` (${result.skipped_count} skipped)` : ''
                    }`,
                    { icon: 'success' },
                );
            } else {
                showToast('No eligible suggested matches to apply', { icon: 'info' });
            }
            router.reload({ only: ['reconciliation', 'comments'] });
        } catch (err) {
            showToast(err instanceof Error ? err.message : 'Could not run auto-match', { icon: 'error' });
        } finally {
            setIsBusy(false);
        }
    };

    const handleInspectException = (statementLineId: string, journalLineId?: string | null) => {
        setReconcileTargetLedgerId(null);
        selectStatementLineAndJump(statementLineId);
        setChosenLedgerLineId(journalLineId ?? null);
    };

    const handleCreateFromException = (
        prefill: SuggestedTransactionPrefill | null,
        statementLine?: StatementLineItem,
    ) => {
        const params = new URLSearchParams();
        if (prefill) {
            params.set('date', prefill.entry_date);
            params.set('description', prefill.description);
            params.set('amount', prefill.amount);
            if (prefill.reference) params.set('reference', prefill.reference);
            params.set('financial_account_id', prefill.financial_account_id);
        } else if (statementLine) {
            params.set('date', statementLine.transaction_date);
            params.set('description', statementLine.description);
            params.set('amount', statementLine.amount);
            if (statementLine.reference) params.set('reference', statementLine.reference);
        }
        if (reconciliation.currency_code) {
            params.set('currency', reconciliation.currency_code);
        }
        if (reconciliation.account_kind) {
            params.set('account_kind', reconciliation.account_kind);
        }
        const qs = params.toString();
        router.visit(workspacePath(slug, `/transactions/create${qs ? `?${qs}` : ''}`));
    };

    const handleCreateTransaction = (statementLine?: StatementLineItem) => {
        const params = new URLSearchParams();
        if (statementLine) {
            params.set('date', statementLine.transaction_date);
            params.set('description', statementLine.description);
            params.set('amount', statementLine.amount);
            if (statementLine.reference) params.set('reference', statementLine.reference);
        }
        if (reconciliation.currency_code) {
            params.set('currency', reconciliation.currency_code);
        }
        if (reconciliation.account_kind) {
            params.set('account_kind', reconciliation.account_kind);
        }
        const qs = params.toString();
        router.visit(workspacePath(slug, `/transactions/create${qs ? `?${qs}` : ''}`));
    };

    // Keyboard shortcuts on Step 2: J/K next/prev line, M confirm & next, / focus search, Esc clear
    useEffect(() => {
        if (step !== 2) return;
        const onKeyDown = (e: KeyboardEvent) => {
            const target = e.target as HTMLElement | null;
            if (
                target &&
                (target.tagName === 'INPUT' ||
                    target.tagName === 'TEXTAREA' ||
                    target.tagName === 'SELECT' ||
                    target.isContentEditable)
            ) {
                return;
            }
            if (e.metaKey || e.ctrlKey || e.altKey) return;

            if (e.key === '/') {
                e.preventDefault();
                searchInputRef.current?.focus();
            } else if (e.key === 'Escape') {
                setReconcileTargetLedgerId(null);
                setChosenLedgerLineId(null);
            } else if (e.key === 'j' || e.key === 'J') {
                if (unmatchedStatementLines.length === 0) return;
                e.preventDefault();
                const idx = unmatchedStatementLines.findIndex((l) => l.id === selectedStatementId);
                const next = unmatchedStatementLines[(idx + 1) % unmatchedStatementLines.length];
                selectStatementLineAndJump(next.id);
            } else if (e.key === 'k' || e.key === 'K') {
                if (unmatchedStatementLines.length === 0) return;
                e.preventDefault();
                const idx = unmatchedStatementLines.findIndex((l) => l.id === selectedStatementId);
                const prev =
                    unmatchedStatementLines[
                        (idx - 1 + unmatchedStatementLines.length) % unmatchedStatementLines.length
                    ];
                selectStatementLineAndJump(prev.id);
            } else if (
                (e.key === 'm' || e.key === 'M') &&
                !readOnly &&
                !isBusy &&
                selectedStatementLine &&
                selectedStatementLine.status === 'unmatched' &&
                candidateLedgerLine
            ) {
                e.preventDefault();
                void handleMatchPair(selectedStatementLine.id, candidateLedgerLine.journal_line_id);
            }
        };
        window.addEventListener('keydown', onKeyDown);
        return () => window.removeEventListener('keydown', onKeyDown);
    }, [
        step,
        unmatchedStatementLines,
        selectedStatementId,
        selectStatementLineAndJump,
        readOnly,
        isBusy,
        selectedStatementLine,
        candidateLedgerLine,
        handleMatchPair,
    ]);

    const periodLabel = formatPeriodLabel(reconciliation.statement_start_date, reconciliation.statement_end_date);
    const totalStatementCount = reconciliation.statement_lines.length;
    const matchedStatementCount = reconciliation.matches.length;

    const statusBadge =
        reconciliation.status === 'completed'
            ? {
                  label: 'Finalized',
                  dot: 'bg-[#1E7E5F]',
                  cls: 'bg-emerald-50 text-[#1E7E5F] ring-emerald-200 dark:bg-emerald-950/60 dark:text-emerald-300 dark:ring-emerald-800',
              }
            : summary.isBalanced && unmatchedStatementLines.length === 0
              ? {
                    label: 'Ready to finalize',
                    dot: 'bg-[#1E7E5F]',
                    cls: 'bg-emerald-50 text-[#1E7E5F] ring-emerald-200 dark:bg-emerald-950/60 dark:text-emerald-300 dark:ring-emerald-800',
                }
              : {
                    label: 'In progress',
                    dot: 'bg-amber-500',
                    cls: 'bg-amber-50 text-amber-800 ring-amber-200 dark:bg-amber-950/40 dark:text-amber-300 dark:ring-amber-800',
                };

    return (
        <AppLayout>
            <Head title={`Reconcile · ${reconciliation.financial_account_name}`} />
            <div className="min-h-dvh bg-[#F7F8FA] px-4 py-3.5 sm:px-5 sm:py-4 dark:bg-slate-950">
                <div className="mx-auto max-w-[1680px] space-y-3.5">
                    {/* Top Breadcrumb & Save Status Bar */}
                    <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-slate-500 dark:text-slate-400">
                        <nav aria-label="Breadcrumb" className="flex items-center gap-1.5">
                            <Link
                                href={workspacePath(slug, '/reconciliations')}
                                className="font-medium hover:text-[#1E7E5F] dark:hover:text-emerald-300"
                            >
                                Reconciliations
                            </Link>
                            <ChevronRight className="h-3.5 w-3.5 text-slate-300 dark:text-slate-600" />
                            <span className="font-medium text-slate-700 dark:text-slate-200">{periodLabel}</span>
                        </nav>
                        <div className="flex items-center gap-1.5 text-[11px] text-slate-400 dark:text-slate-500">
                            <CheckCircle2 className="h-3.5 w-3.5 text-[#1E7E5F]" />
                            <span>{isBusy ? 'Saving changes…' : 'All changes saved'}</span>
                        </div>
                    </div>

                    {/* Account Title Header */}
                    <div className="flex flex-wrap items-center justify-between gap-3">
                        <div className="min-w-0">
                            <div className="flex flex-wrap items-center gap-2.5">
                                <h1 className="truncate text-xl font-bold tracking-tight text-slate-900 sm:text-2xl dark:text-white">
                                    {reconciliation.financial_account_name}
                                </h1>
                                <span
                                    className={`inline-flex shrink-0 items-center gap-1.5 rounded-full px-2.5 py-0.5 text-[11px] font-semibold ring-1 ${statusBadge.cls}`}
                                >
                                    <span className={`h-1.5 w-1.5 rounded-full ${statusBadge.dot}`} />
                                    {statusBadge.label}
                                </span>
                            </div>
                            <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
                                {periodLabel} · {currency}
                            </p>
                        </div>

                        <div className="flex shrink-0 items-center gap-2">
                            <button
                                type="button"
                                disabled={leaving || isBusy}
                                onClick={() => void handleSaveAndLeave()}
                                className="inline-flex shrink-0 cursor-pointer items-center gap-1.5 rounded-lg border border-slate-200 bg-white px-3 py-1.5 text-xs font-semibold whitespace-nowrap text-slate-700 shadow-2xs transition-colors hover:bg-slate-50 disabled:opacity-50 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200 dark:hover:bg-slate-800"
                            >
                                <ArrowLeft className="h-3.5 w-3.5 shrink-0" />
                                {leaving ? 'Saving...' : 'Save & leave'}
                            </button>

                            {/* Overflow Menu */}
                            <div ref={menuRef} className="relative">
                                <button
                                    type="button"
                                    aria-label="More reconciliation actions"
                                    onClick={() => setMenuOpen((v) => !v)}
                                    className="inline-flex h-8 w-8 shrink-0 cursor-pointer items-center justify-center rounded-lg border border-slate-200 bg-white text-slate-600 shadow-2xs transition-colors hover:bg-slate-50 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300 dark:hover:bg-slate-800"
                                >
                                    <MoreHorizontal className="h-4 w-4" />
                                </button>
                                {menuOpen && (
                                    <div className="absolute right-0 z-30 mt-1.5 w-52 overflow-hidden rounded-xl border border-slate-200 bg-white py-1 shadow-lg dark:border-slate-700 dark:bg-slate-900">
                                        {!readOnly && (
                                            <>
                                                <button
                                                    type="button"
                                                    onClick={() => {
                                                        setMenuOpen(false);
                                                        setReconfigureOpen(true);
                                                    }}
                                                    className="flex w-full cursor-pointer items-center gap-2 px-3 py-2 text-left text-xs font-medium text-slate-700 hover:bg-slate-50 dark:text-slate-200 dark:hover:bg-slate-800"
                                                >
                                                    <SlidersHorizontal className="h-3.5 w-3.5 text-slate-400" />
                                                    Reconfigure dates &amp; balances
                                                </button>
                                                <button
                                                    type="button"
                                                    onClick={() => {
                                                        setMenuOpen(false);
                                                        setImportOpen(true);
                                                    }}
                                                    className="flex w-full cursor-pointer items-center gap-2 px-3 py-2 text-left text-xs font-medium text-slate-700 hover:bg-slate-50 dark:text-slate-200 dark:hover:bg-slate-800"
                                                >
                                                    <Upload className="h-3.5 w-3.5 text-slate-400" />
                                                    Import Statement CSV
                                                </button>
                                            </>
                                        )}
                                        {step === 2 && (
                                            <>
                                                <button
                                                    type="button"
                                                    onClick={() => {
                                                        setShowLeftPanel((v) => !v);
                                                        setMenuOpen(false);
                                                    }}
                                                    className="flex w-full cursor-pointer items-center gap-2 px-3 py-2 text-left text-xs font-medium text-slate-700 hover:bg-slate-50 dark:text-slate-200 dark:hover:bg-slate-800"
                                                >
                                                    <PanelLeft className="h-3.5 w-3.5 text-slate-400" />
                                                    {showLeftPanel ? 'Hide bank statement' : 'Show bank statement'}
                                                </button>
                                                <button
                                                    type="button"
                                                    onClick={() => {
                                                        setShowRightPanel((v) => !v);
                                                        setMenuOpen(false);
                                                    }}
                                                    className="flex w-full cursor-pointer items-center gap-2 px-3 py-2 text-left text-xs font-medium text-slate-700 hover:bg-slate-50 dark:text-slate-200 dark:hover:bg-slate-800"
                                                >
                                                    <PanelRight className="h-3.5 w-3.5 text-slate-400" />
                                                    {showRightPanel ? 'Hide right inspector' : 'Show right inspector'}
                                                </button>
                                            </>
                                        )}
                                        {reconciliation.status === 'completed' && allowReopen && (
                                            <button
                                                type="button"
                                                onClick={() => {
                                                    setMenuOpen(false);
                                                    setReopenOpen(true);
                                                }}
                                                className="flex w-full cursor-pointer items-center gap-2 px-3 py-2 text-left text-xs font-medium text-amber-700 hover:bg-amber-50 dark:text-amber-300 dark:hover:bg-amber-950/40"
                                            >
                                                <RotateCcw className="h-3.5 w-3.5" />
                                                Reopen reconciliation
                                            </button>
                                        )}
                                    </div>
                                )}
                            </div>
                        </div>
                    </div>

                    {/* 3-Step Progress Bar (steps + match count ONLY) */}
                    <ReconciliationStepperBar
                        step={step}
                        onStepChange={setStep}
                        statementConfirmed={statementConfirmed}
                        matchedCount={matchedStatementCount}
                        totalCount={totalStatementCount}
                        isBalanced={summary.isBalanced}
                        isCompleted={reconciliation.status === 'completed'}
                    />

                    {/* STEP 1: Statement */}
                    {step === 1 && (
                        <div className="grid grid-cols-1 overflow-hidden rounded-xl border border-slate-200/90 bg-white shadow-2xs xl:grid-cols-[minmax(0,1fr)_320px] 2xl:grid-cols-[minmax(0,1fr)_360px] dark:border-slate-800 dark:bg-slate-900">
                            <div className="h-[72vh] min-w-0 border-b border-slate-200 xl:h-[calc(100dvh-14rem)] xl:min-h-[540px] xl:border-r xl:border-b-0 dark:border-slate-800">
                                <ReconciliationDocumentViewer
                                    imageUrl={reconciliation.statement_preview_image_url ?? null}
                                    imageUrls={reconciliation.statement_page_image_urls}
                                    totalPages={statementPageCount}
                                    documentUrl={reconciliation.statement_document_url}
                                    currentPage={statementPage}
                                    onPageChange={setStatementPage}
                                    boundingBoxes={visibleBoundingBoxes}
                                    activeLineId={activeStatementLineId}
                                    selectedLineId={selectedStatementId}
                                    readOnly={readOnly}
                                    isBusy={isBusy}
                                    onLineHover={handleHoverFromViewer}
                                    onLineSelect={handleSelectFromViewer}
                                    onUploadStatement={(file) => void handleUploadStatement(file)}
                                    onRemoveStatement={(clearLines) => void handleRemoveStatement(clearLines)}
                                    onOpenImportCsv={() => setImportOpen(true)}
                                />
                            </div>
                            <div className="min-w-0 xl:h-[calc(100dvh-14rem)] xl:min-h-[540px]">
                                <ReconciliationStatementDetailsPanel
                                    reconciliation={reconciliation}
                                    currency={currency}
                                    pageCount={statementPageCount}
                                    matchedCount={matchedStatementCount}
                                    readOnly={readOnly}
                                    allowComment={allowReconcile}
                                    canDeleteAnyComment={canDeleteAnyComment}
                                    currentUserId={auth?.user?.id ?? null}
                                    comments={comments}
                                    isBusy={isBusy}
                                    onSaveDetails={(payload) => handleReconfigure(payload)}
                                    onContinueToMatching={() => setStep(2)}
                                    onOpenImportCsv={() => setImportOpen(true)}
                                    onOpenReconfigureModal={() => setReconfigureOpen(true)}
                                    onFocusStatementLine={handleSelectFromViewer}
                                    onHoverStatementLine={handleHoverFromSidebar}
                                    onAddComment={(body, lineId) => handleAddComment(body, lineId)}
                                    onDeleteComment={(commentId) => handleDeleteComment(commentId)}
                                    saveRef={statementDetailsSaveRef}
                                />
                            </div>
                        </div>
                    )}

                    {/* STEP 2: Match entries (with original Deposits / Withdrawals / Ending Balance teal banner) */}
                    {step === 2 && (
                        <>
                            <div
                                data-recon-summary-banner
                                className="rounded-xl bg-[#0F766E] p-3 text-white shadow-2xs dark:bg-[#0D5F59]"
                            >
                                <ReconSummary
                                    accountKind={reconciliation.account_kind}
                                    currency={currency}
                                    summary={summary}
                                />
                            </div>

                            <div
                                className={`grid grid-cols-1 overflow-hidden rounded-xl border border-slate-200/90 bg-white shadow-2xs dark:border-slate-800 dark:bg-slate-900 ${
                                    showLeftPanel && showRightPanel
                                        ? 'xl:grid-cols-[minmax(0,1.35fr)_minmax(0,1fr)_268px] 2xl:grid-cols-[minmax(480px,1.4fr)_minmax(380px,1fr)_310px]'
                                        : showLeftPanel
                                          ? 'lg:grid-cols-[minmax(0,1.35fr)_minmax(0,1fr)] 2xl:grid-cols-[minmax(480px,1.4fr)_minmax(420px,1fr)]'
                                          : showRightPanel
                                            ? 'xl:grid-cols-[minmax(0,1fr)_268px] 2xl:grid-cols-[minmax(0,1fr)_320px]'
                                            : ''
                                }`}
                            >
                                {/* Left Column: Bank Statement Snapshot Viewer */}
                                {showLeftPanel && (
                                    <div className="h-[70vh] min-w-0 border-b border-slate-200 xl:h-[calc(100dvh-16rem)] xl:min-h-[540px] xl:border-r xl:border-b-0 dark:border-slate-800">
                                        <ReconciliationDocumentViewer
                                            imageUrl={reconciliation.statement_preview_image_url ?? null}
                                            imageUrls={reconciliation.statement_page_image_urls}
                                            totalPages={statementPageCount}
                                            documentUrl={reconciliation.statement_document_url}
                                            currentPage={statementPage}
                                            onPageChange={setStatementPage}
                                            boundingBoxes={visibleBoundingBoxes}
                                            activeLineId={activeStatementLineId}
                                            selectedLineId={selectedStatementId}
                                            reconcileMode={Boolean(reconcileTargetLedgerLine)}
                                            matchingLineId={matchingLineId}
                                            matchCandidateByLineId={matchCandidateByLineId}
                                            readOnly={readOnly}
                                            isBusy={isBusy}
                                            onLineHover={handleHoverFromViewer}
                                            onLineSelect={handleSelectFromViewer}
                                            onQuickMatchFromBbox={(slId, jlId) => void handleMatchPair(slId, jlId)}
                                            onReconcileSelect={(slId) => void handleReconcileFromBbox(slId)}
                                            onCreateFromBbox={(slId) => {
                                                const sl = statementLineById.get(slId);
                                                handleCreateTransaction(sl);
                                            }}
                                            onUploadStatement={(file) => void handleUploadStatement(file)}
                                            onRemoveStatement={(clearLines) => void handleRemoveStatement(clearLines)}
                                            onOpenImportCsv={() => setImportOpen(true)}
                                        />
                                    </div>
                                )}

                                {/* Center Column: Journal Entries (or CSV fallback) */}
                                <div className="h-[70vh] min-w-0 border-b border-slate-200 xl:h-[calc(100dvh-16rem)] xl:min-h-[540px] xl:border-r xl:border-b-0 dark:border-slate-800">
                                    {hasStatementSnapshot ? (
                                        <div className="flex h-full min-h-0 flex-col">
                                            <div className="min-h-0 flex-1">
                                                <ReconJournalWorkbench
                                                    slug={slug}
                                                    currency={currency}
                                                    ledgerLines={reconciliation.ledger_lines}
                                                    matches={reconciliation.matches}
                                                    ignoredStatementLines={ignoredStatementLines}
                                                    filterTab={matchFilter}
                                                    onFilterTabChange={setMatchFilter}
                                                    searchQuery={search}
                                                    onSearchChange={setSearch}
                                                    searchInputRef={searchInputRef}
                                                    selectedStatementLine={selectedStatementLine}
                                                    suggestedLedgerLineId={suggestedLedgerLineId}
                                                    activeSuggestion={activeSuggestion}
                                                    matchSuggestions={serverMatchSuggestions}
                                                    chosenLedgerLineId={chosenLedgerLineId}
                                                    reconcileTargetLedgerId={reconcileTargetLedgerId}
                                                    hoveredLedgerLineId={hoveredLedgerLineId}
                                                    flashMatchedLedgerLineId={flashMatchedLedgerId}
                                                    readOnly={readOnly}
                                                    isBusy={isBusy}
                                                    onSelectLedgerLine={handleSelectLedgerInWorkbench}
                                                    onHoverLedgerLine={handleHoverLedgerLine}
                                                    onUnmatch={(matchId) => void handleUnmatch(matchId)}
                                                    onAutoMatch={(minConf) => void handleAutoMatch(minConf)}
                                                    onCancelReconcileMode={() => setReconcileTargetLedgerId(null)}
                                                    onCreateTransaction={() =>
                                                        handleCreateTransaction(selectedStatementLine ?? undefined)
                                                    }
                                                    onRestoreIgnoredLine={(lineId) =>
                                                        void handleToggleIgnore(lineId, false)
                                                    }
                                                    onHoverStatementLine={handleHoverFromSidebar}
                                                />
                                            </div>
                                            {unboxedStatementLines.length > 0 && (
                                                <div className="max-h-52 shrink-0 overflow-y-auto border-t border-slate-200 p-2 dark:border-slate-800">
                                                    <StatementLinesList
                                                        lines={unboxedFilteredStatementLines}
                                                        matches={reconciliation.matches}
                                                        currency={currency}
                                                        totalCount={unboxedStatementLines.length}
                                                        matchedCount={unboxedMatchedCount}
                                                        selectedStatementId={selectedStatementId}
                                                        hoveredMatchId={hoveredMatchId}
                                                        readOnly={readOnly}
                                                        onSelect={(id) => {
                                                            setReconcileTargetLedgerId(null);
                                                            setSelectedStatementId(id);
                                                            setChosenLedgerLineId(null);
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
                                                </div>
                                            )}
                                        </div>
                                    ) : (
                                        <div className="flex h-full min-h-0 flex-col">
                                            <div className="flex flex-wrap items-center justify-between gap-2 border-b border-slate-200 bg-slate-50/70 px-3 py-2 dark:border-slate-800 dark:bg-slate-900/70">
                                                <div className="inline-flex items-center gap-1 rounded-lg bg-slate-200/70 p-0.5 dark:bg-slate-800">
                                                    {(
                                                        [
                                                            { id: 'all', label: 'All' },
                                                            { id: 'unmatched', label: 'Unmatched' },
                                                            { id: 'matched', label: 'Matched' },
                                                        ] as const
                                                    ).map((tabOption) => (
                                                        <button
                                                            key={tabOption.id}
                                                            type="button"
                                                            onClick={() => setMatchFilter(tabOption.id)}
                                                            className={`cursor-pointer rounded-md px-2.5 py-1 text-xs font-semibold transition-colors ${
                                                                matchFilter === tabOption.id
                                                                    ? 'bg-white text-slate-900 shadow-2xs dark:bg-slate-900 dark:text-slate-100'
                                                                    : 'text-slate-600 hover:text-slate-900 dark:text-slate-400 dark:hover:text-slate-200'
                                                            }`}
                                                        >
                                                            {tabOption.label}
                                                        </button>
                                                    ))}
                                                </div>
                                                <input
                                                    type="text"
                                                    value={search}
                                                    onChange={(e) => setSearch(e.target.value)}
                                                    placeholder="Filter CSV & ledger lines..."
                                                    className="w-52 rounded-lg border border-slate-200 bg-white px-2.5 py-1 text-xs text-slate-800 focus:border-[#1E7E5F] focus:outline-none dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
                                                />
                                            </div>
                                            <div className="grid min-h-0 flex-1 grid-cols-1 gap-3 overflow-y-auto p-3 lg:grid-cols-2">
                                                <StatementLinesList
                                                    lines={filteredStatementLines}
                                                    matches={reconciliation.matches}
                                                    currency={currency}
                                                    totalCount={reconciliation.statement_lines.length}
                                                    selectedStatementId={selectedStatementId}
                                                    hoveredMatchId={hoveredMatchId}
                                                    readOnly={readOnly}
                                                    onSelect={(id) => {
                                                        setReconcileTargetLedgerId(null);
                                                        setSelectedStatementId(id);
                                                        setChosenLedgerLineId(null);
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
                                        </div>
                                    )}
                                </div>

                                {/* Right Column: Confirm Match Inspector */}
                                {showRightPanel && (
                                    <div className="min-w-0 xl:h-[calc(100dvh-16rem)] xl:min-h-[540px]">
                                        <ReconciliationMatchPanel
                                            reconciliation={reconciliation}
                                            currency={currency}
                                            selectedStatementLine={selectedStatementLine}
                                            selectedStatementPage={
                                                selectedStatementLine
                                                    ? (pageByLineId.get(selectedStatementLine.id) ?? null)
                                                    : null
                                            }
                                            selectedStatementLineIndex={selectedStatementIndex}
                                            candidateLedgerLine={candidateLedgerLine}
                                            activeSuggestion={activeSuggestion}
                                            exceptions={reconciliation.exceptions ?? []}
                                            matchedLedgerLine={selectedMatchedLedgerLine}
                                            matchedRecord={selectedMatchedRecord}
                                            unmatchedStatementLines={unmatchedStatementLines}
                                            ignoredStatementLines={ignoredStatementLines}
                                            readOnly={readOnly}
                                            allowComment={allowReconcile}
                                            canDeleteAnyComment={canDeleteAnyComment}
                                            currentUserId={auth?.user?.id ?? null}
                                            comments={comments}
                                            isBusy={isBusy}
                                            onConfirmMatch={(slId, jlId) => void handleMatchPair(slId, jlId)}
                                            onUnmatch={(matchId) => void handleUnmatch(matchId)}
                                            onChooseDifferentEntry={() => {
                                                setChosenLedgerLineId(null);
                                                setMatchFilter('unmatched');
                                                searchInputRef.current?.focus();
                                            }}
                                            onToggleIgnore={(lineId, ignored) =>
                                                void handleToggleIgnore(lineId, ignored)
                                            }
                                            onCreateTransaction={(sl) => handleCreateTransaction(sl)}
                                            onCreateFromException={handleCreateFromException}
                                            onInspectException={handleInspectException}
                                            onSelectStatementLine={selectStatementLineAndJump}
                                            onFocusStatementLine={handleSelectFromViewer}
                                            onHoverStatementLine={handleHoverFromSidebar}
                                            onContinueToReview={() => setStep(3)}
                                            onAddComment={(body, lineId) => handleAddComment(body, lineId)}
                                            onDeleteComment={(commentId) => handleDeleteComment(commentId)}
                                        />
                                    </div>
                                )}
                            </div>

                            {/* Subtle Keyboard Shortcut Legend */}
                            <div className="hidden flex-wrap items-center justify-between gap-2 px-1 text-[11px] text-slate-400 sm:flex dark:text-slate-500">
                                <div className="flex flex-wrap items-center gap-4">
                                    <span>
                                        <kbd className="rounded border border-slate-200 bg-white px-1 py-0.5 font-mono text-[10px] text-slate-600 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300">
                                            J
                                        </kbd>{' '}
                                        /{' '}
                                        <kbd className="rounded border border-slate-200 bg-white px-1 py-0.5 font-mono text-[10px] text-slate-600 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300">
                                            K
                                        </kbd>{' '}
                                        Next / previous line
                                    </span>
                                    <span>
                                        <kbd className="rounded border border-slate-200 bg-white px-1 py-0.5 font-mono text-[10px] text-slate-600 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300">
                                            M
                                        </kbd>{' '}
                                        Confirm &amp; next
                                    </span>
                                    <span>
                                        <kbd className="rounded border border-slate-200 bg-white px-1 py-0.5 font-mono text-[10px] text-slate-600 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300">
                                            /
                                        </kbd>{' '}
                                        Search entries
                                    </span>
                                </div>
                                <button
                                    type="button"
                                    onClick={() => setStep(3)}
                                    className="inline-flex cursor-pointer items-center gap-1 font-medium text-[#1E7E5F] hover:underline dark:text-emerald-400"
                                >
                                    Go to Review &amp; finalize
                                    <ChevronRight className="h-3.5 w-3.5" />
                                </button>
                            </div>
                        </>
                    )}

                    {/* STEP 3: Review & finalize */}
                    {step === 3 && (
                        <ReconciliationReviewStep
                            reconciliation={reconciliation}
                            currency={currency}
                            summary={summary}
                            pageCount={statementPageCount}
                            pageByLineId={pageByLineId}
                            unmatchedStatementLines={unmatchedStatementLines}
                            ignoredStatementLines={ignoredStatementLines}
                            matchedCount={matchedStatementCount}
                            totalCount={totalStatementCount}
                            readOnly={readOnly}
                            allowReopen={allowReopen}
                            allowComment={allowReconcile}
                            canDeleteAnyComment={canDeleteAnyComment}
                            currentUserId={auth?.user?.id ?? null}
                            comments={comments}
                            isBusy={isBusy}
                            onGoToStatement={() => setStep(1)}
                            onGoToMatching={(lineId) => {
                                setStep(2);
                                if (lineId) {
                                    selectStatementLineAndJump(lineId);
                                }
                            }}
                            onOpenFinalizeModal={() => setFinalizeOpen(true)}
                            onOpenReopenModal={() => setReopenOpen(true)}
                            onOpenReconfigureModal={() => setReconfigureOpen(true)}
                            onFocusStatementLine={handleSelectFromViewer}
                            onHoverStatementLine={handleHoverFromSidebar}
                            onAddComment={(body, lineId) => handleAddComment(body, lineId)}
                            onDeleteComment={(commentId) => handleDeleteComment(commentId)}
                        />
                    )}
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
