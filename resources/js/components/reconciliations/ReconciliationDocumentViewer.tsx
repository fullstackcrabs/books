import {
    AlertTriangle,
    ChevronLeft,
    ChevronRight,
    ExternalLink,
    FileImage,
    FileText,
    Link2,
    Plus,
    RotateCcw,
    Trash2,
    Upload,
    ZoomIn,
    ZoomOut,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { ChangeEvent, KeyboardEvent, MouseEvent } from 'react';

export interface StatementBoundingBox {
    statementLineId: string;
    label: string;
    amount?: string;
    /** Normalized [ymin, xmin, ymax, xmax] in 0..1000 coordinates */
    bbox: [number, number, number, number];
    /** 0-indexed page number */
    page: number;
    status: 'matched' | 'unmatched' | 'ignored';
}

export interface BboxMatchCandidate {
    journalLineId: string;
    entryNumber: string;
    description: string;
    partyName?: string | null;
}

interface ReconciliationDocumentViewerProps {
    imageUrl: string | null;
    imageUrls?: string[];
    documentUrl?: string | null;
    boundingBoxes: StatementBoundingBox[];
    activeLineId: string | null;
    selectedLineId: string | null;
    currentPage: number;
    totalPages: number;
    readOnly: boolean;
    isBusy?: boolean;
    /** True when user clicked an unmatched Journal Entry and is picking an unmatched bbox to match */
    reconcileMode?: boolean;
    /** Statement line ID that was just matched (plays 1.2s green flash animation) */
    matchingLineId?: string | null;
    /** Map of statementLineId -> exact-amount unmatched Journal Entry candidate */
    matchCandidateByLineId?: Map<string, BboxMatchCandidate>;
    onPageChange: (page: number) => void;
    onLineHover: (lineId: string | null) => void;
    onLineSelect: (lineId: string) => void;
    onReconcileSelect?: (statementLineId: string) => void;
    onQuickMatchFromBbox?: (statementLineId: string, journalLineId: string) => void;
    onCreateFromBbox?: (statementLineId: string) => void;
    onUploadStatement?: (file: File) => void;
    onRemoveStatement?: (clearLines: boolean) => void;
    onOpenImportCsv?: () => void;
}

const VB_WIDTH = 1000;
const MAX_UPLOAD_BYTES = 15 * 1024 * 1024;
const MIN_ZOOM = 0.75;
const MAX_ZOOM = 3.5;
const ZOOM_STEP = 0.25;

export function ReconciliationDocumentViewer({
    imageUrl,
    imageUrls,
    documentUrl,
    boundingBoxes,
    activeLineId,
    selectedLineId,
    currentPage,
    totalPages,
    readOnly,
    isBusy = false,
    reconcileMode = false,
    matchingLineId = null,
    matchCandidateByLineId,
    onPageChange,
    onLineHover,
    onLineSelect,
    onReconcileSelect,
    onQuickMatchFromBbox,
    onCreateFromBbox,
    onUploadStatement,
    onRemoveStatement,
    onOpenImportCsv,
}: ReconciliationDocumentViewerProps) {
    const containerRef = useRef<HTMLDivElement>(null);
    const fileInputRef = useRef<HTMLInputElement>(null);
    const activeImageUrl = imageUrls?.[currentPage - 1] ?? imageUrl;
    const openUrl = documentUrl ?? activeImageUrl;
    const hasDocument = Boolean(activeImageUrl || documentUrl);
    const [removeConfirmOpen, setRemoveConfirmOpen] = useState(false);
    const [clearLinesOnRemove, setClearLinesOnRemove] = useState(false);
    const [uploadError, setUploadError] = useState<string | null>(null);

    const handleFilePicked = (e: ChangeEvent<HTMLInputElement>) => {
        const file = e.target.files?.[0];
        e.target.value = '';
        if (!file || !onUploadStatement) return;
        if (file.size > MAX_UPLOAD_BYTES) {
            setUploadError('Statement file exceeds maximum size of 15 MB.');
            return;
        }
        setUploadError(null);
        setRemoveConfirmOpen(false);
        onUploadStatement(file);
    };

    const triggerFilePicker = () => {
        if (readOnly || isBusy) return;
        setUploadError(null);
        fileInputRef.current?.click();
    };

    const pageBoxes = useMemo(
        () => boundingBoxes.filter((b) => b.page === currentPage - 1),
        [boundingBoxes, currentPage],
    );

    // Per-page counts for the multipage pill bar (0-indexed page -> { total, unmatched })
    const pageMeta = useMemo(() => {
        const meta = new Map<number, { total: number; unmatched: number }>();
        for (let i = 0; i < totalPages; i++) {
            meta.set(i, { total: 0, unmatched: 0 });
        }
        for (const box of boundingBoxes) {
            const entry = meta.get(box.page) ?? { total: 0, unmatched: 0 };
            entry.total += 1;
            if (box.status === 'unmatched') entry.unmatched += 1;
            meta.set(box.page, entry);
        }
        return meta;
    }, [boundingBoxes, totalPages]);

    const [imgNatural, setImgNatural] = useState<{ w: number; h: number } | null>(null);
    const [loadedUrls, setLoadedUrls] = useState<Set<string>>(() => new Set());
    const imageLoaded = activeImageUrl ? loadedUrls.has(activeImageUrl) : false;
    const [zoom, setZoom] = useState(1);
    const [pan, setPan] = useState({ x: 0, y: 0 });
    const [isPanning, setIsPanning] = useState(false);
    const panStart = useRef({ x: 0, y: 0 });
    const panOrigin = useRef({ x: 0, y: 0 });
    const [popoverBox, setPopoverBox] = useState<StatementBoundingBox | null>(null);
    const [flashLineId, setFlashLineId] = useState<string | null>(null);
    const popoverCloseTimer = useRef<ReturnType<typeof setTimeout> | null>(null);

    // Reset pan & popover when changing pages so the new page starts centered
    useEffect(() => {
        setPan({ x: 0, y: 0 });
        setPopoverBox(null);
    }, [currentPage]);

    // Brief green flash animation when a match succeeds
    useEffect(() => {
        if (!matchingLineId) return;
        setFlashLineId(matchingLineId);
        const timer = setTimeout(() => setFlashLineId(null), 1200);
        return () => clearTimeout(timer);
    }, [matchingLineId]);

    useEffect(() => {
        if (!activeImageUrl) {
            setImgNatural(null);
            return;
        }
        let cancelled = false;
        const img = new Image();
        img.onload = () => {
            if (!cancelled && img.naturalWidth > 0 && img.naturalHeight > 0) {
                setImgNatural({ w: img.naturalWidth, h: img.naturalHeight });
                setLoadedUrls((prev) => {
                    if (prev.has(activeImageUrl)) return prev;
                    const next = new Set(prev);
                    next.add(activeImageUrl);
                    return next;
                });
            }
        };
        img.onerror = () => {
            if (!cancelled) {
                setLoadedUrls((prev) => {
                    if (prev.has(activeImageUrl)) return prev;
                    const next = new Set(prev);
                    next.add(activeImageUrl);
                    return next;
                });
            }
        };
        img.src = activeImageUrl;
        return () => {
            cancelled = true;
        };
    }, [activeImageUrl]);

    const vbHeight = useMemo(() => {
        if (!imgNatural) return 1414;
        return Math.round((imgNatural.h / imgNatural.w) * VB_WIDTH);
    }, [imgNatural]);

    const viewBox = useMemo(() => {
        const w = VB_WIDTH / zoom;
        const h = vbHeight / zoom;
        const cx = VB_WIDTH / 2 - pan.x;
        const cy = vbHeight / 2 - pan.y;
        return `${cx - w / 2} ${cy - h / 2} ${w} ${h}`;
    }, [zoom, pan, vbHeight]);

    // Smoothly scroll the container so an externally hovered box stays in view
    useEffect(() => {
        if (!activeLineId) return;
        const box = pageBoxes.find((b) => b.statementLineId === activeLineId);
        if (!box) return;
        const rectEl = containerRef.current?.querySelector(`[data-bbox-line-id="${activeLineId}"]`);
        if (rectEl && typeof rectEl.scrollIntoView === 'function') {
            rectEl.scrollIntoView({ behavior: 'smooth', block: 'nearest' });
        }
    }, [activeLineId, pageBoxes]);

    const handleZoomIn = useCallback(() => setZoom((z) => Math.min(MAX_ZOOM, Number((z + ZOOM_STEP).toFixed(2)))), []);
    const handleZoomOut = useCallback(() => setZoom((z) => Math.max(MIN_ZOOM, Number((z - ZOOM_STEP).toFixed(2)))), []);
    const handleZoomReset = useCallback(() => {
        setZoom(1);
        setPan({ x: 0, y: 0 });
    }, []);

    const handleMouseDown = useCallback(
        (e: MouseEvent) => {
            if (e.button !== 0 || zoom <= 1) return;
            setIsPanning(true);
            panStart.current = { x: e.clientX, y: e.clientY };
            panOrigin.current = { ...pan };
        },
        [pan, zoom],
    );

    const handleMouseMove = useCallback(
        (e: MouseEvent) => {
            if (!isPanning || !containerRef.current) return;
            const rect = containerRef.current.getBoundingClientRect();
            const scaleX = VB_WIDTH / Math.max(rect.width, 1);
            const scaleY = vbHeight / Math.max(rect.height, 1);
            const dx = ((e.clientX - panStart.current.x) * scaleX) / zoom;
            const dy = ((e.clientY - panStart.current.y) * scaleY) / zoom;
            setPan({
                x: panOrigin.current.x + dx,
                y: panOrigin.current.y + dy,
            });
        },
        [isPanning, zoom, vbHeight],
    );

    const handleMouseUp = useCallback(() => setIsPanning(false), []);

    const handleKeyDown = useCallback(
        (e: KeyboardEvent<HTMLDivElement>) => {
            if (totalPages <= 1) return;
            if (e.key === 'ArrowLeft' && currentPage > 1) {
                e.preventDefault();
                onPageChange(currentPage - 1);
            } else if (e.key === 'ArrowRight' && currentPage < totalPages) {
                e.preventDefault();
                onPageChange(currentPage + 1);
            }
        },
        [currentPage, totalPages, onPageChange],
    );

    const clearPopoverCloseTimer = useCallback(() => {
        if (popoverCloseTimer.current) {
            clearTimeout(popoverCloseTimer.current);
            popoverCloseTimer.current = null;
        }
    }, []);

    const schedulePopoverClose = useCallback(() => {
        clearPopoverCloseTimer();
        popoverCloseTimer.current = setTimeout(() => {
            setPopoverBox(null);
        }, 160);
    }, [clearPopoverCloseTimer]);

    useEffect(() => clearPopoverCloseTimer, [clearPopoverCloseTimer]);

    // Search all pages so if selectedLineId is on another page we can still show its info + page jump
    const activeBox = useMemo(() => {
        const targetId = activeLineId ?? selectedLineId;
        if (!targetId) return null;
        return boundingBoxes.find((b) => b.statementLineId === targetId) ?? null;
    }, [boundingBoxes, activeLineId, selectedLineId]);

    const popoverCandidate =
        popoverBox && matchCandidateByLineId ? (matchCandidateByLineId.get(popoverBox.statementLineId) ?? null) : null;

    return (
        <div
            tabIndex={0}
            onKeyDown={handleKeyDown}
            className="flex h-full flex-col overflow-hidden rounded-xl border border-slate-200 bg-white focus:outline-none focus-visible:ring-2 focus-visible:ring-[var(--color-app-header-teal)] dark:border-slate-700 dark:bg-slate-800/80"
        >
            {/* Viewer Toolbar */}
            <div className="flex flex-wrap items-center justify-between gap-2 border-b border-slate-200 bg-slate-50 px-3 py-2 dark:border-slate-700 dark:bg-slate-800">
                <div className="flex items-center gap-2">
                    <FileImage className="h-3.5 w-3.5 text-[var(--color-app-header-teal)]" />
                    <span className="text-xs font-bold tracking-wider text-slate-600 uppercase dark:text-slate-300">
                        Statement Snapshot
                    </span>
                    {pageBoxes.length > 0 && (
                        <span className="rounded-full bg-slate-200/80 px-1.5 py-0.5 font-mono text-[10px] font-semibold text-slate-600 dark:bg-slate-700 dark:text-slate-300">
                            {pageBoxes.length} {pageBoxes.length === 1 ? 'box' : 'boxes'}
                        </span>
                    )}
                </div>

                <div className="flex items-center gap-1">
                    {totalPages > 1 && (
                        <div className="mr-1 flex items-center gap-0.5 rounded-lg border border-slate-200 bg-white px-1 py-0.5 dark:border-slate-700 dark:bg-slate-900">
                            <button
                                type="button"
                                disabled={currentPage <= 1}
                                onClick={() => onPageChange(Math.max(1, currentPage - 1))}
                                aria-label="Previous statement page"
                                className="cursor-pointer rounded p-0.5 text-slate-500 hover:bg-slate-100 disabled:cursor-default disabled:opacity-30 dark:text-slate-400 dark:hover:bg-slate-800"
                            >
                                <ChevronLeft className="h-3.5 w-3.5" />
                            </button>
                            <span
                                data-statement-page-indicator
                                className="tabular-figures px-1 font-mono text-[11px] font-semibold text-slate-700 dark:text-slate-200"
                            >
                                {currentPage} / {totalPages}
                            </span>
                            <button
                                type="button"
                                disabled={currentPage >= totalPages}
                                onClick={() => onPageChange(Math.min(totalPages, currentPage + 1))}
                                aria-label="Next statement page"
                                className="cursor-pointer rounded p-0.5 text-slate-500 hover:bg-slate-100 disabled:cursor-default disabled:opacity-30 dark:text-slate-400 dark:hover:bg-slate-800"
                            >
                                <ChevronRight className="h-3.5 w-3.5" />
                            </button>
                        </div>
                    )}

                    {activeImageUrl && (
                        <>
                            <button
                                type="button"
                                onClick={handleZoomOut}
                                disabled={zoom <= MIN_ZOOM}
                                aria-label="Zoom out"
                                className="cursor-pointer rounded p-1 text-slate-500 hover:bg-slate-200/70 disabled:cursor-default disabled:opacity-30 dark:text-slate-400 dark:hover:bg-slate-700"
                            >
                                <ZoomOut className="h-3.5 w-3.5" />
                            </button>
                            <span className="tabular-figures w-9 text-center font-mono text-[10px] font-semibold text-slate-600 dark:text-slate-300">
                                {Math.round(zoom * 100)}%
                            </span>
                            <button
                                type="button"
                                onClick={handleZoomIn}
                                disabled={zoom >= MAX_ZOOM}
                                aria-label="Zoom in"
                                className="cursor-pointer rounded p-1 text-slate-500 hover:bg-slate-200/70 disabled:cursor-default disabled:opacity-30 dark:text-slate-400 dark:hover:bg-slate-700"
                            >
                                <ZoomIn className="h-3.5 w-3.5" />
                            </button>
                            {(zoom !== 1 || pan.x !== 0 || pan.y !== 0) && (
                                <button
                                    type="button"
                                    onClick={handleZoomReset}
                                    aria-label="Reset zoom"
                                    className="cursor-pointer rounded p-1 text-slate-500 hover:bg-slate-200/70 dark:text-slate-400 dark:hover:bg-slate-700"
                                >
                                    <RotateCcw className="h-3 w-3" />
                                </button>
                            )}
                        </>
                    )}

                    {openUrl && (
                        <a
                            href={openUrl}
                            target="_blank"
                            rel="noopener noreferrer"
                            className="ml-1 inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] font-semibold text-[var(--color-app-header-teal)] hover:bg-emerald-50 dark:hover:bg-emerald-950/40"
                        >
                            Open
                            <ExternalLink className="h-3 w-3" />
                        </a>
                    )}

                    {!readOnly && onUploadStatement && hasDocument && (
                        <button
                            type="button"
                            disabled={isBusy}
                            onClick={triggerFilePicker}
                            title="Replace statement document (PDF or image)"
                            className="inline-flex cursor-pointer items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] font-semibold text-slate-600 hover:bg-slate-200/70 disabled:opacity-50 dark:text-slate-300 dark:hover:bg-slate-700"
                        >
                            <Upload className="h-3 w-3" />
                            Replace
                        </button>
                    )}

                    {!readOnly && onRemoveStatement && hasDocument && (
                        <button
                            type="button"
                            disabled={isBusy}
                            onClick={() => {
                                setClearLinesOnRemove(false);
                                setRemoveConfirmOpen((v) => !v);
                            }}
                            aria-label="Remove statement document"
                            title="Remove statement document"
                            className="cursor-pointer rounded p-1 text-slate-400 hover:bg-red-50 hover:text-red-600 disabled:opacity-50 dark:hover:bg-red-950/40 dark:hover:text-red-400"
                        >
                            <Trash2 className="h-3.5 w-3.5" />
                        </button>
                    )}
                </div>
            </div>

            <input
                ref={fileInputRef}
                type="file"
                accept="application/pdf,image/png,image/jpeg,image/webp,image/svg+xml"
                onChange={handleFilePicked}
                className="hidden"
                data-statement-file-input
            />

            {uploadError && (
                <div className="border-b border-red-200 bg-red-50 px-3 py-1.5 text-[11px] font-medium text-red-700 dark:border-red-900/60 dark:bg-red-950/40 dark:text-red-300">
                    {uploadError}
                </div>
            )}

            {removeConfirmOpen && !readOnly && onRemoveStatement && (
                <div
                    data-remove-statement-confirm
                    className="space-y-2 border-b border-red-200 bg-red-50/90 px-3 py-2.5 text-xs dark:border-red-900/60 dark:bg-red-950/40"
                >
                    <p className="font-semibold text-red-800 dark:text-red-200">
                        Remove attached bank statement document?
                    </p>
                    <label className="flex cursor-pointer items-center gap-2 text-[11px] text-red-700 dark:text-red-300">
                        <input
                            type="checkbox"
                            checked={clearLinesOnRemove}
                            onChange={(e) => setClearLinesOnRemove(e.target.checked)}
                            className="rounded border-red-300 text-red-600 focus:ring-red-500"
                        />
                        Also delete unmatched statement lines
                    </label>
                    <div className="flex items-center gap-2">
                        <button
                            type="button"
                            disabled={isBusy}
                            onClick={() => {
                                onRemoveStatement(clearLinesOnRemove);
                                setRemoveConfirmOpen(false);
                                setClearLinesOnRemove(false);
                            }}
                            className="cursor-pointer rounded-md bg-red-600 px-2.5 py-1 text-[11px] font-semibold text-white hover:bg-red-700 disabled:opacity-50"
                        >
                            {isBusy ? 'Removing…' : 'Remove Statement'}
                        </button>
                        <button
                            type="button"
                            disabled={isBusy}
                            onClick={() => {
                                setRemoveConfirmOpen(false);
                                setClearLinesOnRemove(false);
                            }}
                            className="cursor-pointer rounded-md border border-slate-200 bg-white px-2.5 py-1 text-[11px] font-semibold text-slate-600 hover:bg-slate-50 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300"
                        >
                            Cancel
                        </button>
                    </div>
                </div>
            )}

            {/* Multipage quick-jump pill strip */}
            {totalPages > 1 && (
                <div className="flex items-center gap-1 overflow-x-auto border-b border-slate-200 bg-slate-50/60 px-3 py-1.5 dark:border-slate-700 dark:bg-slate-800/50">
                    {Array.from({ length: totalPages }, (_, idx) => {
                        const pageNum = idx + 1;
                        const stats = pageMeta.get(idx) ?? { total: 0, unmatched: 0 };
                        const isCurrent = pageNum === currentPage;
                        return (
                            <button
                                key={pageNum}
                                type="button"
                                data-statement-page-pill={pageNum}
                                onClick={() => onPageChange(pageNum)}
                                className={`inline-flex shrink-0 cursor-pointer items-center gap-1.5 rounded-md px-2 py-0.5 text-[11px] font-semibold transition-colors ${
                                    isCurrent
                                        ? 'bg-[var(--color-app-header-teal)] text-white shadow-2xs'
                                        : 'bg-white text-slate-600 ring-1 ring-slate-200 hover:bg-slate-100 dark:bg-slate-900 dark:text-slate-300 dark:ring-slate-700 dark:hover:bg-slate-800'
                                }`}
                            >
                                <span>P{pageNum}</span>
                                <span
                                    className={`font-mono text-[10px] ${
                                        isCurrent ? 'text-white/85' : 'text-slate-400 dark:text-slate-500'
                                    }`}
                                >
                                    ({stats.total})
                                </span>
                                {stats.unmatched > 0 && (
                                    <span
                                        title={`${stats.unmatched} unmatched on page ${pageNum}`}
                                        className={`h-1.5 w-1.5 rounded-full ${isCurrent ? 'bg-amber-300' : 'bg-amber-500'}`}
                                    />
                                )}
                            </button>
                        );
                    })}
                </div>
            )}

            {/* Reconcile mode banner (user clicked an unmatched Journal Entry) */}
            {reconcileMode && !readOnly && (
                <div className="flex items-center gap-2 border-b border-cyan-200 bg-cyan-50 px-3 py-2 text-xs dark:border-cyan-800/60 dark:bg-cyan-950/50">
                    <Link2 className="h-3.5 w-3.5 shrink-0 text-cyan-600 dark:text-cyan-400" />
                    <span className="font-medium text-cyan-800 dark:text-cyan-200">
                        Click an unmatched statement box to reconcile
                    </span>
                </div>
            )}

            {/* Active box tooltip strip */}
            {activeBox && (
                <div className="flex items-center justify-between gap-2 border-b border-slate-200 bg-teal-50/80 px-3 py-1.5 text-xs dark:border-slate-700 dark:bg-teal-950/40">
                    <div className="flex min-w-0 items-center gap-2">
                        <span
                            className={`h-2 w-2 shrink-0 rounded-full ${
                                activeBox.status === 'matched'
                                    ? 'bg-emerald-500'
                                    : activeBox.status === 'ignored'
                                      ? 'bg-slate-400'
                                      : 'bg-amber-500'
                            }`}
                        />
                        <span className="truncate font-medium text-slate-900 dark:text-slate-100">
                            {activeBox.label}
                        </span>
                        {totalPages > 1 && activeBox.page !== currentPage - 1 && (
                            <button
                                type="button"
                                onClick={() => onPageChange(activeBox.page + 1)}
                                className="shrink-0 cursor-pointer rounded bg-white px-1.5 py-0.5 text-[10px] font-semibold text-[var(--color-app-header-teal)] ring-1 ring-teal-200 hover:bg-teal-50 dark:bg-slate-900 dark:ring-teal-800"
                            >
                                Page {activeBox.page + 1}
                            </button>
                        )}
                    </div>
                    {activeBox.amount && (
                        <span className="tabular-figures shrink-0 font-mono font-semibold text-slate-700 dark:text-slate-200">
                            {activeBox.amount}
                        </span>
                    )}
                </div>
            )}

            {/* SVG Statement Canvas, Raw Document Card, or Empty State */}
            {!activeImageUrl ? (
                documentUrl ? (
                    <div className="flex flex-1 flex-col items-center justify-center gap-3 px-6 py-12 text-center">
                        <div className="flex h-12 w-12 items-center justify-center rounded-2xl bg-teal-50 text-[var(--color-app-header-teal)] dark:bg-teal-950/50 dark:text-teal-300">
                            <FileText className="h-6 w-6" />
                        </div>
                        <div className="space-y-1">
                            <p className="text-sm font-semibold text-slate-800 dark:text-slate-100">
                                Statement document attached
                            </p>
                            <p className="max-w-xs text-xs text-slate-500 dark:text-slate-400">
                                Open the attached statement file in a new tab, or replace it with a PNG/JPEG/WebP page
                                image for inline preview.
                            </p>
                        </div>
                        <div className="flex flex-wrap items-center justify-center gap-2">
                            <a
                                href={documentUrl}
                                target="_blank"
                                rel="noopener noreferrer"
                                className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--color-app-header-teal)] px-3 py-1.5 text-xs font-semibold text-white hover:bg-[#248f82]"
                            >
                                Open Statement
                                <ExternalLink className="h-3.5 w-3.5" />
                            </a>
                            {!readOnly && onUploadStatement && (
                                <button
                                    type="button"
                                    disabled={isBusy}
                                    onClick={triggerFilePicker}
                                    className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg border border-slate-200 bg-white px-3 py-1.5 text-xs font-semibold text-slate-700 hover:bg-slate-50 disabled:opacity-50 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200 dark:hover:bg-slate-800"
                                >
                                    <Upload className="h-3.5 w-3.5 text-[var(--color-app-header-teal)]" />
                                    Replace Statement
                                </button>
                            )}
                        </div>
                    </div>
                ) : (
                    <div className="flex flex-1 flex-col items-center justify-center gap-3 px-6 py-12 text-center">
                        <div className="flex h-12 w-12 items-center justify-center rounded-2xl bg-slate-100 text-slate-400 dark:bg-slate-800 dark:text-slate-500">
                            <FileImage className="h-6 w-6" />
                        </div>
                        <div className="space-y-1">
                            <p className="text-sm font-semibold text-slate-700 dark:text-slate-200">
                                No statement snapshot attached
                            </p>
                            <p className="max-w-xs text-xs text-slate-500 dark:text-slate-400">
                                Upload a PDF or image bank statement (up to 15 MB), or import statement lines via CSV.
                            </p>
                        </div>
                        <div className="flex flex-wrap items-center justify-center gap-2">
                            {!readOnly && onUploadStatement && (
                                <button
                                    type="button"
                                    disabled={isBusy}
                                    onClick={triggerFilePicker}
                                    className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg bg-[var(--color-app-header-teal)] px-3 py-1.5 text-xs font-semibold text-white hover:bg-[#248f82] disabled:opacity-50"
                                >
                                    <Upload className="h-3.5 w-3.5" />
                                    {isBusy ? 'Uploading…' : 'Upload Statement'}
                                </button>
                            )}
                            {!readOnly && onOpenImportCsv && (
                                <button
                                    type="button"
                                    disabled={isBusy}
                                    onClick={onOpenImportCsv}
                                    className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg border border-slate-200 bg-white px-3 py-1.5 text-xs font-semibold text-slate-700 hover:bg-slate-50 disabled:opacity-50 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200 dark:hover:bg-slate-800"
                                >
                                    <Upload className="h-3.5 w-3.5 text-[var(--color-app-header-teal)]" />
                                    Import Statement CSV
                                </button>
                            )}
                        </div>
                    </div>
                )
            ) : (
                <div className="relative flex flex-1 flex-col overflow-hidden">
                    <div
                        ref={containerRef}
                        onMouseDown={handleMouseDown}
                        onMouseMove={handleMouseMove}
                        onMouseUp={handleMouseUp}
                        onMouseLeave={() => {
                            handleMouseUp();
                            schedulePopoverClose();
                        }}
                        className={`flex-1 overflow-auto bg-slate-100/80 p-2 select-none dark:bg-slate-950/70 ${
                            zoom > 1 ? (isPanning ? 'cursor-grabbing' : 'cursor-grab') : ''
                        }`}
                    >
                        <svg
                            viewBox={viewBox}
                            className="h-auto w-full rounded-lg bg-white shadow-xs"
                            role="img"
                            aria-label={`Bank statement page ${currentPage} of ${totalPages}`}
                        >
                            <image
                                href={activeImageUrl}
                                x={0}
                                y={0}
                                width={VB_WIDTH}
                                height={vbHeight}
                                preserveAspectRatio="none"
                                onLoad={() => {
                                    if (activeImageUrl) {
                                        setLoadedUrls((prev) => {
                                            if (prev.has(activeImageUrl)) return prev;
                                            const next = new Set(prev);
                                            next.add(activeImageUrl);
                                            return next;
                                        });
                                    }
                                }}
                            />

                            {pageBoxes.map((box) => {
                                const [ymin, xmin, ymax, xmax] = box.bbox;
                                const x = xmin;
                                const y = (ymin / 1000) * vbHeight;
                                const w = Math.max(4, xmax - xmin);
                                const h = Math.max(4, ((ymax - ymin) / 1000) * vbHeight);

                                const isActive = activeLineId === box.statementLineId;
                                const isSelected = selectedLineId === box.statementLineId;
                                const isMatched = box.status === 'matched';
                                const isIgnored = box.status === 'ignored';
                                const isFlashing = flashLineId === box.statementLineId;
                                const reconcileClickable = reconcileMode && !readOnly && !isMatched && !isIgnored;

                                const fill = isFlashing
                                    ? 'rgba(16, 185, 129, 0.36)'
                                    : isActive
                                      ? isMatched
                                          ? 'rgba(16, 185, 129, 0.28)'
                                          : 'rgba(14, 165, 233, 0.28)'
                                      : isSelected
                                        ? 'rgba(42, 157, 143, 0.25)'
                                        : reconcileClickable
                                          ? 'rgba(6, 182, 212, 0.18)'
                                          : isMatched
                                            ? reconcileMode
                                                ? 'rgba(16, 185, 129, 0.06)'
                                                : 'rgba(16, 185, 129, 0.12)'
                                            : isIgnored
                                              ? 'rgba(148, 163, 184, 0.12)'
                                              : 'rgba(245, 158, 11, 0.14)';

                                const stroke = isFlashing
                                    ? '#059669'
                                    : isActive
                                      ? isMatched
                                          ? '#059669'
                                          : '#0284c7'
                                      : isSelected
                                        ? '#2a9d8f'
                                        : reconcileClickable
                                          ? '#06b6d4'
                                          : isMatched
                                            ? '#10b981'
                                            : isIgnored
                                              ? '#94a3b8'
                                              : '#f59e0b';

                                return (
                                    <g
                                        key={box.statementLineId}
                                        data-bbox-line-id={box.statementLineId}
                                        onMouseEnter={() => {
                                            onLineHover(box.statementLineId);
                                            if (!readOnly && !reconcileMode && box.status === 'unmatched') {
                                                clearPopoverCloseTimer();
                                                setPopoverBox(box);
                                            }
                                        }}
                                        onMouseLeave={() => {
                                            onLineHover(null);
                                            schedulePopoverClose();
                                        }}
                                        onClick={(e) => {
                                            e.stopPropagation();
                                            if (reconcileClickable && onReconcileSelect) {
                                                onReconcileSelect(box.statementLineId);
                                            } else if (!isIgnored || !readOnly) {
                                                onLineSelect(box.statementLineId);
                                            }
                                        }}
                                        className={
                                            reconcileClickable
                                                ? 'cursor-crosshair'
                                                : isIgnored && readOnly
                                                  ? 'cursor-default'
                                                  : 'cursor-pointer'
                                        }
                                    >
                                        <rect
                                            x={x}
                                            y={y}
                                            width={w}
                                            height={h}
                                            rx={4}
                                            fill={fill}
                                            stroke={stroke}
                                            strokeWidth={
                                                isFlashing || isActive || isSelected
                                                    ? 3.5
                                                    : reconcileClickable
                                                      ? 2.25
                                                      : 1.75
                                            }
                                            strokeDasharray={
                                                isIgnored
                                                    ? '6 4'
                                                    : !isMatched && !reconcileClickable && !isActive && !isSelected
                                                      ? '4 2'
                                                      : undefined
                                            }
                                        />
                                        <title>
                                            {box.label}
                                            {box.amount ? ` · ${box.amount}` : ''} ({box.status})
                                        </title>
                                    </g>
                                );
                            })}
                        </svg>
                    </div>

                    {/* Floating quick-action popover for unmatched bounding boxes */}
                    {popoverBox &&
                        popoverBox.status === 'unmatched' &&
                        !readOnly &&
                        !reconcileMode &&
                        (popoverCandidate || onCreateFromBbox) && (
                            <div
                                data-bbox-popover={popoverBox.statementLineId}
                                onMouseEnter={clearPopoverCloseTimer}
                                onMouseLeave={schedulePopoverClose}
                                className="absolute top-3 right-3 z-20 w-60 rounded-xl border bg-white/95 p-3 shadow-lg backdrop-blur-xs dark:bg-slate-900/95"
                                style={{
                                    borderColor: popoverCandidate
                                        ? 'rgba(6, 182, 212, 0.45)'
                                        : 'rgba(245, 158, 11, 0.45)',
                                }}
                            >
                                <div className="flex items-center gap-1.5">
                                    {popoverCandidate ? (
                                        <>
                                            <span className="flex h-5 w-5 items-center justify-center rounded-full bg-cyan-500/15 text-cyan-600 dark:text-cyan-400">
                                                <Link2 className="h-3 w-3" />
                                            </span>
                                            <span className="text-[11px] font-semibold text-cyan-700 dark:text-cyan-300">
                                                Match Available
                                            </span>
                                        </>
                                    ) : (
                                        <>
                                            <span className="flex h-5 w-5 items-center justify-center rounded-full bg-amber-500/15 text-amber-600 dark:text-amber-400">
                                                <AlertTriangle className="h-3 w-3" />
                                            </span>
                                            <span className="text-[11px] font-semibold text-amber-700 dark:text-amber-300">
                                                Missing Transaction
                                            </span>
                                        </>
                                    )}
                                </div>

                                <div className="mt-1.5 space-y-0.5">
                                    <p className="truncate text-xs font-medium text-slate-800 dark:text-slate-100">
                                        {popoverBox.label}
                                    </p>
                                    {popoverBox.amount && (
                                        <p className="tabular-figures font-mono text-xs font-semibold text-slate-900 dark:text-white">
                                            {popoverBox.amount}
                                        </p>
                                    )}
                                    {popoverCandidate && (
                                        <p className="truncate text-[11px] text-slate-500 dark:text-slate-400">
                                            {popoverCandidate.entryNumber} · {popoverCandidate.description}
                                        </p>
                                    )}
                                </div>

                                {popoverCandidate && onQuickMatchFromBbox ? (
                                    <button
                                        type="button"
                                        onClick={(e) => {
                                            e.stopPropagation();
                                            onQuickMatchFromBbox(
                                                popoverBox.statementLineId,
                                                popoverCandidate.journalLineId,
                                            );
                                            setPopoverBox(null);
                                        }}
                                        className="mt-2.5 flex w-full cursor-pointer items-center justify-center gap-1.5 rounded-lg bg-cyan-600 px-2.5 py-1.5 text-[11px] font-semibold text-white hover:bg-cyan-700"
                                    >
                                        <Link2 className="h-3 w-3" />
                                        Link Transaction
                                    </button>
                                ) : onCreateFromBbox ? (
                                    <button
                                        type="button"
                                        onClick={(e) => {
                                            e.stopPropagation();
                                            onCreateFromBbox(popoverBox.statementLineId);
                                            setPopoverBox(null);
                                        }}
                                        className="mt-2.5 flex w-full cursor-pointer items-center justify-center gap-1.5 rounded-lg bg-[var(--color-app-header-teal)] px-2.5 py-1.5 text-[11px] font-semibold text-white hover:bg-[#248f82]"
                                    >
                                        <Plus className="h-3 w-3" />
                                        Create Transaction
                                    </button>
                                ) : null}
                            </div>
                        )}

                    {/* Per-page loading indicator */}
                    {!imageLoaded && (
                        <div className="pointer-events-none absolute inset-0 flex items-center justify-center bg-slate-100/60 dark:bg-slate-950/60">
                            <div className="flex items-center gap-2 rounded-lg bg-white px-3 py-2 text-xs font-medium text-slate-600 shadow-xs dark:bg-slate-900 dark:text-slate-300">
                                <span className="h-3.5 w-3.5 animate-spin rounded-full border-2 border-[var(--color-app-header-teal)] border-t-transparent" />
                                Loading page {currentPage}…
                            </div>
                        </div>
                    )}
                </div>
            )}
        </div>
    );
}
