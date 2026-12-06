import { Link2, Send, Trash2 } from 'lucide-react';
import { type FormEvent, useMemo, useState } from 'react';
import type { ReconciliationCommentItem, ReconciliationDetail } from '@/types/books';
import { formatMoney } from '@/lib/money';

interface NotesTabProps {
    reconciliation: ReconciliationDetail;
    currency: string;
    comments: ReconciliationCommentItem[];
    allowComment: boolean;
    canDeleteAnyComment: boolean;
    currentUserId: string | number | null;
    isBusy: boolean;
    onFocusStatementLine: (lineId: string) => void;
    onHoverStatementLine: (lineId: string | null) => void;
    onAddComment?: (body: string, statementLineId: string | null) => Promise<boolean>;
    onDeleteComment?: (commentId: string) => Promise<void>;
}

const noteDraftCache = new Map<string, { userId: string; body: string; lineId: string }>();

function purgeOtherUsersDrafts(activeUserId: string) {
    for (const [key, entry] of noteDraftCache.entries()) {
        if (entry.userId !== activeUserId) {
            noteDraftCache.delete(key);
        }
    }
}

export function ReconciliationNotesTab({
    reconciliation,
    currency,
    comments,
    allowComment,
    canDeleteAnyComment,
    currentUserId,
    isBusy,
    onFocusStatementLine,
    onHoverStatementLine,
    onAddComment,
    onDeleteComment,
}: NotesTabProps) {
    const activeUserKey = currentUserId !== null ? String(currentUserId) : '';
    const cacheKey = activeUserKey ? `${activeUserKey}:${reconciliation.id}` : '';

    const statementLineMap = useMemo(
        () => new Map(reconciliation.statement_lines.map((l) => [l.id, l])),
        [reconciliation.statement_lines],
    );

    const [commentBody, setCommentBodyState] = useState(() => {
        if (!cacheKey) return '';
        purgeOtherUsersDrafts(activeUserKey);
        return noteDraftCache.get(cacheKey)?.body ?? '';
    });
    const [commentLineId, setCommentLineIdState] = useState(() => {
        if (!cacheKey) return '';
        return noteDraftCache.get(cacheKey)?.lineId ?? '';
    });

    const hasRemovedLinkedLine = Boolean(commentLineId && !statementLineMap.has(commentLineId));
    const effectiveLineId = hasRemovedLinkedLine ? '' : commentLineId;

    const setCommentBody = (next: string) => {
        setCommentBodyState(next);
        if (!cacheKey) return;
        purgeOtherUsersDrafts(activeUserKey);
        const prev = noteDraftCache.get(cacheKey) ?? { userId: activeUserKey, body: '', lineId: '' };
        noteDraftCache.set(cacheKey, { ...prev, userId: activeUserKey, body: next });
    };

    const setCommentLineId = (next: string) => {
        setCommentLineIdState(next);
        if (!cacheKey) return;
        purgeOtherUsersDrafts(activeUserKey);
        const prev = noteDraftCache.get(cacheKey) ?? { userId: activeUserKey, body: '', lineId: '' };
        noteDraftCache.set(cacheKey, { ...prev, userId: activeUserKey, lineId: next });
    };

    const handleSubmitComment = async (e: FormEvent) => {
        e.preventDefault();
        const trimmed = commentBody.trim();
        if (!trimmed || !onAddComment || hasRemovedLinkedLine) return;
        const ok = await onAddComment(trimmed, effectiveLineId || null);
        if (ok) {
            setCommentBodyState('');
            setCommentLineIdState('');
            if (cacheKey) noteDraftCache.delete(cacheKey);
        }
    };

    return (
        <div className="flex flex-col gap-3">
            {comments.length === 0 ? (
                <p className="rounded-lg border border-dashed border-slate-200 px-3 py-5 text-center text-xs text-slate-500 dark:border-slate-700 dark:text-slate-400">
                    No notes yet. Add review notes or link a note to a specific statement line.
                </p>
            ) : (
                <div className="space-y-2">
                    {comments.map((comment) => {
                        const linkedLine = comment.statement_line_id
                            ? statementLineMap.get(comment.statement_line_id)
                            : null;
                        const canDelete =
                            allowComment &&
                            Boolean(onDeleteComment) &&
                            (canDeleteAnyComment ||
                                (currentUserId !== null && String(comment.user_id) === String(currentUserId)));

                        return (
                            <div
                                key={comment.id}
                                data-recon-comment-id={comment.id}
                                className="rounded-lg border border-slate-200 bg-slate-50/70 p-2.5 dark:border-slate-700 dark:bg-slate-800/50"
                            >
                                <div className="flex items-start justify-between gap-2">
                                    <div className="min-w-0">
                                        <p className="truncate text-xs font-semibold text-slate-800 dark:text-slate-100">
                                            {comment.user_name}
                                        </p>
                                        <p className="font-mono text-[10px] text-slate-400 dark:text-slate-500">
                                            {comment.created_at.slice(0, 16).replace('T', ' ')}
                                        </p>
                                    </div>
                                    {canDelete && (
                                        <button
                                            type="button"
                                            disabled={isBusy}
                                            onClick={() => void onDeleteComment?.(comment.id)}
                                            aria-label="Delete comment"
                                            className="cursor-pointer rounded p-1 text-slate-400 hover:bg-red-50 hover:text-red-600 disabled:opacity-50 dark:hover:bg-red-950/40 dark:hover:text-red-400"
                                        >
                                            <Trash2 className="h-3 w-3" />
                                        </button>
                                    )}
                                </div>
                                <p className="mt-1.5 text-xs whitespace-pre-wrap text-slate-700 dark:text-slate-200">
                                    {comment.body}
                                </p>
                                {linkedLine && (
                                    <button
                                        type="button"
                                        onClick={() => onFocusStatementLine(linkedLine.id)}
                                        onMouseEnter={() => onHoverStatementLine(linkedLine.id)}
                                        onMouseLeave={() => onHoverStatementLine(null)}
                                        className="mt-2 inline-flex max-w-full cursor-pointer items-center gap-1 rounded-md bg-white px-2 py-0.5 text-[10px] font-medium text-[#1E7E5F] ring-1 ring-emerald-200 hover:bg-emerald-50 dark:bg-slate-800 dark:text-emerald-300 dark:ring-emerald-800"
                                    >
                                        <Link2 className="h-2.5 w-2.5 shrink-0" />
                                        <span className="truncate">
                                            {linkedLine.transaction_date} · {linkedLine.description}
                                        </span>
                                    </button>
                                )}
                            </div>
                        );
                    })}
                </div>
            )}

            {allowComment && onAddComment && (
                <form
                    onSubmit={(e) => void handleSubmitComment(e)}
                    className="space-y-2 border-t border-slate-200 pt-3 dark:border-slate-700"
                >
                    <textarea
                        rows={3}
                        value={commentBody}
                        onChange={(e) => setCommentBody(e.target.value)}
                        placeholder="Add a reconciliation note…"
                        className="w-full rounded-lg border border-slate-200 bg-white px-2.5 py-2 text-xs text-slate-900 placeholder:text-slate-400 focus:border-[#1E7E5F] focus:outline-none dark:border-slate-700 dark:bg-slate-900 dark:text-slate-100"
                    />
                    {hasRemovedLinkedLine && (
                        <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-amber-200 bg-amber-50 px-2.5 py-1.5 text-[11px] text-amber-800 dark:border-amber-800/60 dark:bg-amber-950/40 dark:text-amber-200">
                            <span>Linked statement line was removed.</span>
                            <button
                                type="button"
                                onClick={() => setCommentLineId('')}
                                className="cursor-pointer font-semibold underline hover:no-underline"
                            >
                                Switch to general note
                            </button>
                        </div>
                    )}
                    {reconciliation.statement_lines.length > 0 && (
                        <select
                            value={hasRemovedLinkedLine ? '__removed__' : effectiveLineId}
                            onChange={(e) => setCommentLineId(e.target.value)}
                            aria-label="Link note to statement line"
                            className="w-full rounded-lg border border-slate-200 bg-white px-2 py-1.5 text-[11px] text-slate-700 focus:border-[#1E7E5F] focus:outline-none dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200"
                        >
                            {hasRemovedLinkedLine && (
                                <option value="__removed__" disabled>
                                    Choose another line or switch to general note…
                                </option>
                            )}
                            <option value="">General note (no line linked)</option>
                            {reconciliation.statement_lines.map((line) => (
                                <option key={line.id} value={line.id}>
                                    {line.transaction_date} · {line.description} ({formatMoney(line.amount, currency)})
                                </option>
                            ))}
                        </select>
                    )}
                    <button
                        type="submit"
                        disabled={isBusy || !commentBody.trim() || hasRemovedLinkedLine}
                        className="inline-flex w-full cursor-pointer items-center justify-center gap-1.5 rounded-lg bg-[#1E7E5F] px-3 py-1.5 text-xs font-semibold text-white hover:bg-[#17654c] disabled:cursor-not-allowed disabled:opacity-50"
                    >
                        <Send className="h-3 w-3" />
                        {isBusy ? 'Posting…' : 'Post Note'}
                    </button>
                </form>
            )}
        </div>
    );
}

export function ReconciliationActivityTab({ reconciliation }: { reconciliation: ReconciliationDetail }) {
    const matchedCount = reconciliation.matches.length;
    const ignoredCount = reconciliation.statement_lines.filter((l) => l.status === 'ignored').length;

    return (
        <ol className="space-y-3 border-l-2 border-slate-200 pl-3 text-xs dark:border-slate-700">
            <li>
                <p className="font-semibold text-slate-800 dark:text-slate-200">Statement window configured</p>
                <p className="font-mono text-[11px] text-slate-500 dark:text-slate-400">
                    {reconciliation.statement_start_date} → {reconciliation.statement_end_date}
                </p>
            </li>
            <li>
                <p className="font-semibold text-slate-800 dark:text-slate-200">
                    {reconciliation.statement_lines.length} statement lines loaded
                </p>
                <p className="text-[11px] text-slate-500 dark:text-slate-400">
                    {matchedCount} matched · {ignoredCount} ignored
                </p>
            </li>
            {reconciliation.matches.slice(0, 8).map((match) => (
                <li key={match.id}>
                    <p className="font-medium text-slate-700 dark:text-slate-300">
                        Line matched ({formatMoney(match.matched_amount, reconciliation.currency_code || 'PHP')})
                    </p>
                    {match.created_at && (
                        <p className="font-mono text-[10px] text-slate-400 dark:text-slate-500">
                            {match.created_at.slice(0, 16).replace('T', ' ')}
                        </p>
                    )}
                </li>
            ))}
            {reconciliation.status === 'completed' && (
                <li>
                    <p className="font-semibold text-emerald-700 dark:text-emerald-400">Reconciliation finalized</p>
                    <p className="text-[11px] text-slate-500 dark:text-slate-400">
                        Cleared ledger lines are locked for this period.
                    </p>
                </li>
            )}
        </ol>
    );
}
