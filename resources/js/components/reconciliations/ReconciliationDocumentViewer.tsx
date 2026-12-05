import { ChevronLeft, ChevronRight, ExternalLink, FileImage, RotateCcw, Upload, ZoomIn, ZoomOut } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { MouseEvent } from 'react';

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
    onPageChange: (page: number) => void;
    onLineHover: (lineId: string | null) => void;
    onLineSelect: (lineId: string) => void;
    onOpenImportCsv?: () => void;
}

const VB_WIDTH = 1000;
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
    onPageChange,
    onLineHover,
    onLineSelect,
    onOpenImportCsv,
}: ReconciliationDocumentViewerProps) {
    const containerRef = useRef<HTMLDivElement>(null);
    const activeImageUrl = imageUrls?.[currentPage - 1] ?? imageUrl;
    const openUrl = documentUrl ?? activeImageUrl;

    const pageBoxes = useMemo(
        () => boundingBoxes.filter((b) => b.page === currentPage - 1),
        [boundingBoxes, currentPage],
    );

    const [imgNatural, setImgNatural] = useState<{ w: number; h: number } | null>(null);
    const [zoom, setZoom] = useState(1);
    const [pan, setPan] = useState({ x: 0, y: 0 });
    const [isPanning, setIsPanning] = useState(false);
    const panStart = useRef({ x: 0, y: 0 });
    const panOrigin = useRef({ x: 0, y: 0 });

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
            }
        };
        img.src = activeImageUrl;
        return () => {
            cancelled = true;
        };
    }, [activeImageUrl]);

    const vbHeight = useMemo(() => {
        if (!imgNatural) return 1294;
        return Math.round((imgNatural.h / imgNatural.w) * VB_WIDTH);
    }, [imgNatural]);

    const viewBox = useMemo(() => {
        const w = VB_WIDTH / zoom;
        const h = vbHeight / zoom;
        const cx = VB_WIDTH / 2 - pan.x;
        const cy = vbHeight / 2 - pan.y;
        return `${cx - w / 2} ${cy - h / 2} ${w} ${h}`;
    }, [zoom, pan, vbHeight]);

    // Smoothly pan or scroll the container so an externally hovered box stays in view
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

    const activeBox = useMemo(
        () => pageBoxes.find((b) => b.statementLineId === (activeLineId ?? selectedLineId)) ?? null,
        [pageBoxes, activeLineId, selectedLineId],
    );

    return (
        <div className="flex h-full flex-col overflow-hidden rounded-xl border border-slate-200 bg-white dark:border-slate-700 dark:bg-slate-800/80">
            {/* Viewer Toolbar */}
            <div className="flex flex-wrap items-center justify-between gap-2 border-b border-slate-200 bg-slate-50 px-3 py-2 dark:border-slate-700 dark:bg-slate-800">
                <div className="flex items-center gap-2">
                    <FileImage className="h-3.5 w-3.5 text-[var(--color-app-header-teal)]" />
                    <span className="text-xs font-bold tracking-wider text-slate-600 uppercase dark:text-slate-300">
                        Statement Snapshot
                    </span>
                    {pageBoxes.length > 0 && (
                        <span className="rounded-full bg-slate-200/80 px-1.5 py-0.5 font-mono text-[10px] font-semibold text-slate-600 dark:bg-slate-700 dark:text-slate-300">
                            {pageBoxes.length} boxes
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
                                className="rounded p-0.5 text-slate-500 hover:bg-slate-100 disabled:opacity-30 dark:text-slate-400 dark:hover:bg-slate-800"
                            >
                                <ChevronLeft className="h-3.5 w-3.5" />
                            </button>
                            <span className="tabular-figures px-1 font-mono text-[11px] font-semibold text-slate-700 dark:text-slate-200">
                                {currentPage} / {totalPages}
                            </span>
                            <button
                                type="button"
                                disabled={currentPage >= totalPages}
                                onClick={() => onPageChange(Math.min(totalPages, currentPage + 1))}
                                aria-label="Next statement page"
                                className="rounded p-0.5 text-slate-500 hover:bg-slate-100 disabled:opacity-30 dark:text-slate-400 dark:hover:bg-slate-800"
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
                                className="rounded p-1 text-slate-500 hover:bg-slate-200/70 disabled:opacity-30 dark:text-slate-400 dark:hover:bg-slate-700"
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
                                className="rounded p-1 text-slate-500 hover:bg-slate-200/70 disabled:opacity-30 dark:text-slate-400 dark:hover:bg-slate-700"
                            >
                                <ZoomIn className="h-3.5 w-3.5" />
                            </button>
                            {(zoom !== 1 || pan.x !== 0 || pan.y !== 0) && (
                                <button
                                    type="button"
                                    onClick={handleZoomReset}
                                    aria-label="Reset zoom"
                                    className="rounded p-1 text-slate-500 hover:bg-slate-200/70 dark:text-slate-400 dark:hover:bg-slate-700"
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
                </div>
            </div>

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
                    </div>
                    {activeBox.amount && (
                        <span className="tabular-figures shrink-0 font-mono font-semibold text-slate-700 dark:text-slate-200">
                            {activeBox.amount}
                        </span>
                    )}
                </div>
            )}

            {/* SVG Statement Canvas or Empty State */}
            {!activeImageUrl ? (
                <div className="flex flex-1 flex-col items-center justify-center gap-3 px-6 py-12 text-center">
                    <div className="flex h-12 w-12 items-center justify-center rounded-2xl bg-slate-100 text-slate-400 dark:bg-slate-800 dark:text-slate-500">
                        <FileImage className="h-6 w-6" />
                    </div>
                    <div className="space-y-1">
                        <p className="text-sm font-semibold text-slate-700 dark:text-slate-200">
                            No statement snapshot attached
                        </p>
                        <p className="max-w-xs text-xs text-slate-500 dark:text-slate-400">
                            When a statement image or PDF preview with line bounding boxes is attached, hover any box or
                            transaction to highlight and auto-scroll between them.
                        </p>
                    </div>
                    {!readOnly && onOpenImportCsv && (
                        <button
                            type="button"
                            onClick={onOpenImportCsv}
                            className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg border border-slate-200 bg-white px-3 py-1.5 text-xs font-semibold text-slate-700 hover:bg-slate-50 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200 dark:hover:bg-slate-800"
                        >
                            <Upload className="h-3.5 w-3.5 text-[var(--color-app-header-teal)]" />
                            Import Statement CSV
                        </button>
                    )}
                </div>
            ) : (
                <div
                    ref={containerRef}
                    onMouseDown={handleMouseDown}
                    onMouseMove={handleMouseMove}
                    onMouseUp={handleMouseUp}
                    onMouseLeave={handleMouseUp}
                    className={`relative flex-1 overflow-auto bg-slate-100/80 p-2 select-none dark:bg-slate-950/70 ${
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

                            const fill = isActive
                                ? isMatched
                                    ? 'rgba(16, 185, 129, 0.28)'
                                    : 'rgba(14, 165, 233, 0.28)'
                                : isSelected
                                  ? 'rgba(42, 157, 143, 0.25)'
                                  : isMatched
                                    ? 'rgba(16, 185, 129, 0.12)'
                                    : isIgnored
                                      ? 'rgba(148, 163, 184, 0.12)'
                                      : 'rgba(245, 158, 11, 0.14)';

                            const stroke = isActive
                                ? isMatched
                                    ? '#059669'
                                    : '#0284c7'
                                : isSelected
                                  ? '#2a9d8f'
                                  : isMatched
                                    ? '#10b981'
                                    : isIgnored
                                      ? '#94a3b8'
                                      : '#f59e0b';

                            return (
                                <g
                                    key={box.statementLineId}
                                    data-bbox-line-id={box.statementLineId}
                                    onMouseEnter={() => onLineHover(box.statementLineId)}
                                    onMouseLeave={() => onLineHover(null)}
                                    onClick={(e) => {
                                        e.stopPropagation();
                                        if (!isIgnored || !readOnly) {
                                            onLineSelect(box.statementLineId);
                                        }
                                    }}
                                    className={isIgnored && readOnly ? 'cursor-default' : 'cursor-pointer'}
                                >
                                    <rect
                                        x={x}
                                        y={y}
                                        width={w}
                                        height={h}
                                        rx={4}
                                        fill={fill}
                                        stroke={stroke}
                                        strokeWidth={isActive || isSelected ? 3.5 : 1.75}
                                        strokeDasharray={isIgnored ? '6 4' : undefined}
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
            )}
        </div>
    );
}
