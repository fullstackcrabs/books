import { Link, router } from '@inertiajs/react';
import { ArrowUpRight, Check, Copy, FileText, Loader2, MessageSquare, Send, Trash2, UserPlus } from 'lucide-react';
import { useState } from 'react';
import { useToast } from '@/components/ui/Toast';
import { getCsrfHeaders } from '@/lib/csrf';
import {
    type AccountComment,
    type AccountItem,
    canManageWorkspace,
    type WorkspaceRole,
    workspacePath,
} from '@/types/books';

type SidebarTab = 'details' | 'comments' | 'people';

interface CategoryDetailSidebarProps {
    slug: string;
    category: AccountItem;
    parent: AccountItem | null;
    comments: AccountComment[];
    canComment: boolean;
    currentUserId?: string | number | null;
    workspaceRole?: WorkspaceRole;
}

function formatCommentTimestamp(iso: string): string {
    const d = new Date(iso);
    if (Number.isNaN(d.getTime())) return iso;
    return d.toLocaleDateString('en-US', { month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit' });
}

export function CategoryDetailSidebar({
    slug,
    category,
    parent,
    comments,
    canComment,
    currentUserId,
    workspaceRole,
}: CategoryDetailSidebarProps) {
    const { showToast } = useToast();
    const [activeTab, setActiveTab] = useState<SidebarTab>('details');
    const [shareInput, setShareInput] = useState('');
    const [copied, setCopied] = useState(false);

    // Comment composer state
    const [commentBody, setCommentBody] = useState('');
    const [posting, setPosting] = useState(false);
    const [deletingId, setDeletingId] = useState<string | null>(null);
    const [commentError, setCommentError] = useState<string | null>(null);

    const isWorkspaceAdmin = canManageWorkspace(workspaceRole);
    const detailPath = workspacePath(slug, `/accounts/category/${category.id}`);
    const shareUrl = typeof window !== 'undefined' ? `${window.location.origin}${detailPath}` : detailPath;

    const handleCopy = async () => {
        try {
            if (navigator.clipboard?.writeText) {
                await navigator.clipboard.writeText(shareUrl);
            } else {
                const ta = document.createElement('textarea');
                ta.value = shareUrl;
                ta.style.position = 'fixed';
                ta.style.opacity = '0';
                document.body.appendChild(ta);
                ta.select();
                document.execCommand('copy');
                document.body.removeChild(ta);
            }
            setCopied(true);
            showToast('Category link copied', { icon: 'success' });
            window.setTimeout(() => setCopied(false), 2000);
        } catch {
            showToast('Could not copy link', { icon: 'error' });
        }
    };

    const handlePostComment = async (e: React.FormEvent) => {
        e.preventDefault();
        const trimmed = commentBody.trim();
        if (!trimmed || !canComment || posting) return;
        setCommentError(null);
        setPosting(true);
        try {
            const res = await fetch(workspacePath(slug, `/accounts/${category.id}/comments`), {
                method: 'POST',
                credentials: 'same-origin',
                headers: {
                    Accept: 'application/json',
                    'Content-Type': 'application/json',
                    ...getCsrfHeaders(),
                },
                body: JSON.stringify({ body: trimmed }),
            });
            if (!res.ok) {
                const payload = (await res.json().catch(() => null)) as { message?: string; error?: string } | null;
                throw new Error(payload?.message || payload?.error || `HTTP ${res.status}`);
            }
            setCommentBody('');
            router.reload({ only: ['comments'] });
        } catch (err) {
            setCommentError(err instanceof Error ? err.message : 'Could not post comment.');
        } finally {
            setPosting(false);
        }
    };

    const handleDeleteComment = async (commentId: string) => {
        if (deletingId) return;
        setDeletingId(commentId);
        setCommentError(null);
        try {
            const res = await fetch(workspacePath(slug, `/accounts/${category.id}/comments/${commentId}`), {
                method: 'DELETE',
                credentials: 'same-origin',
                headers: {
                    Accept: 'application/json',
                    ...getCsrfHeaders(),
                },
            });
            if (!res.ok) {
                const payload = (await res.json().catch(() => null)) as { message?: string; error?: string } | null;
                throw new Error(payload?.message || payload?.error || `HTTP ${res.status}`);
            }
            router.reload({ only: ['comments'] });
        } catch (err) {
            setCommentError(err instanceof Error ? err.message : 'Could not delete comment.');
        } finally {
            setDeletingId(null);
        }
    };

    const tabs: Array<{ key: SidebarTab; label: string; icon: React.ReactNode }> = [
        { key: 'details', label: 'Details', icon: <FileText className="h-4 w-4" /> },
        { key: 'comments', label: 'Comments', icon: <MessageSquare className="h-4 w-4" /> },
        { key: 'people', label: 'People', icon: <UserPlus className="h-4 w-4" /> },
    ];

    const isActive = category.is_active !== false && category.status !== 'deactivated';

    return (
        <div className="flex h-full w-full flex-col overflow-hidden rounded-2xl bg-white shadow-[0_4px_24px_rgba(0,0,0,0.08)] dark:bg-[#1e293b]">
            {/* Tab bar — Indigo gradient */}
            <div className="flex shrink-0 justify-evenly gap-2 bg-gradient-to-r from-[#4338ca] to-[#6366f1] px-4 py-3 dark:from-[#312e81] dark:to-[#4f46e5]">
                {tabs.map(({ key, label, icon }) => (
                    <button
                        key={key}
                        type="button"
                        aria-label={label}
                        title={label}
                        data-sidebar-tab={key}
                        onClick={() => setActiveTab(key)}
                        className={`relative flex h-11 w-20 cursor-pointer items-center justify-center rounded-full transition-colors ${
                            activeTab === key
                                ? 'bg-white/20 text-white'
                                : 'text-white/55 hover:bg-white/10 hover:text-white'
                        }`}
                    >
                        {icon}
                        {key === 'comments' && comments.length > 0 && (
                            <span className="absolute top-1.5 right-3 flex h-4 min-w-4 items-center justify-center rounded-full bg-white px-1 text-[10px] font-bold text-indigo-700">
                                {comments.length}
                            </span>
                        )}
                    </button>
                ))}
            </div>

            <div className="flex-1 overflow-y-auto p-5">
                {activeTab === 'details' && (
                    <div className="flex flex-col items-center pt-3">
                        <div className="mb-4 flex h-16 w-16 items-center justify-center rounded-full bg-indigo-100 text-2xl font-bold text-indigo-600 dark:bg-indigo-950/70 dark:text-indigo-300">
                            {category.name.substring(0, 2).toUpperCase()}
                        </div>
                        <h2 className="text-center text-base font-semibold text-[#1e293b] dark:text-white">
                            {category.name}
                        </h2>
                        <div className="mt-6 w-full space-y-4 text-left">
                            {parent && (
                                <div>
                                    <label className="mb-1 block text-xs font-medium text-[#64748b] dark:text-slate-400">
                                        Parent Category
                                    </label>
                                    <Link
                                        href={workspacePath(slug, `/accounts/category/${parent.id}`)}
                                        className="inline-flex items-center gap-1 text-sm font-medium text-indigo-600 no-underline hover:underline dark:text-indigo-400"
                                    >
                                        {parent.name}
                                        <ArrowUpRight className="h-3.5 w-3.5" />
                                    </Link>
                                </div>
                            )}
                            <div>
                                <label className="mb-1 block text-xs font-medium text-[#64748b] dark:text-slate-400">
                                    Type
                                </label>
                                <div className="text-sm capitalize text-[#1e293b] dark:text-slate-200">
                                    {category.account_type?.replace(/_/g, ' ') || '—'}
                                </div>
                            </div>
                            <div>
                                <label className="mb-1 block text-xs font-medium text-[#64748b] dark:text-slate-400">
                                    Account Number
                                </label>
                                <div className="inline-block rounded bg-slate-50 px-2 py-1 font-mono text-sm text-[#1e293b] dark:bg-slate-800 dark:text-slate-200">
                                    {category.account_number || '—'}
                                </div>
                            </div>
                            <div>
                                <label className="mb-1 block text-xs font-medium text-[#64748b] dark:text-slate-400">
                                    Description
                                </label>
                                <div className="text-sm leading-relaxed text-[#1e293b] dark:text-slate-300">
                                    {category.description || 'No description provided.'}
                                </div>
                            </div>
                            <div>
                                <label className="mb-1 block text-xs font-medium text-[#64748b] dark:text-slate-400">
                                    Status
                                </label>
                                <div className="flex items-center gap-2">
                                    <span
                                        className={`h-2 w-2 rounded-full ${
                                            isActive ? 'bg-emerald-500' : 'bg-slate-300 dark:bg-slate-600'
                                        }`}
                                    />
                                    <span className="text-sm text-[#1e293b] dark:text-white">
                                        {isActive ? 'Active' : 'Inactive'}
                                    </span>
                                </div>
                            </div>
                        </div>
                    </div>
                )}

                {activeTab === 'comments' && (
                    <div className="flex h-full flex-col gap-3">
                        <div className="flex-1 space-y-2.5 overflow-y-auto">
                            {comments.length === 0 ? (
                                <p className="py-8 text-center text-xs text-slate-400 dark:text-slate-500">
                                    No comments yet on this category.
                                </p>
                            ) : (
                                comments.map((c) => {
                                    const canDelete =
                                        isWorkspaceAdmin ||
                                        (canComment &&
                                            currentUserId != null &&
                                            String(c.user_id) === String(currentUserId));
                                    return (
                                        <div
                                            key={c.id}
                                            className="rounded-xl border border-slate-100 bg-slate-50/70 p-3 dark:border-slate-700/60 dark:bg-slate-800/60"
                                        >
                                            <div className="flex items-start justify-between gap-2">
                                                <div className="min-w-0">
                                                    <p className="truncate text-xs font-semibold text-slate-800 dark:text-slate-100">
                                                        {c.author_name}
                                                    </p>
                                                    <p className="text-[10px] text-slate-400">
                                                        {formatCommentTimestamp(c.created_at)}
                                                    </p>
                                                </div>
                                                {canDelete && (
                                                    <button
                                                        type="button"
                                                        aria-label="Delete comment"
                                                        disabled={deletingId === c.id}
                                                        onClick={() => void handleDeleteComment(c.id)}
                                                        className="cursor-pointer rounded p-1 text-slate-400 hover:bg-rose-50 hover:text-rose-600 disabled:opacity-50 dark:hover:bg-rose-950/40"
                                                    >
                                                        {deletingId === c.id ? (
                                                            <Loader2 className="h-3.5 w-3.5 animate-spin" />
                                                        ) : (
                                                            <Trash2 className="h-3.5 w-3.5" />
                                                        )}
                                                    </button>
                                                )}
                                            </div>
                                            <p className="mt-1.5 whitespace-pre-wrap text-xs leading-relaxed text-slate-700 dark:text-slate-200">
                                                {c.body}
                                            </p>
                                        </div>
                                    );
                                })
                            )}
                        </div>

                        {commentError && (
                            <p className="rounded-lg bg-rose-50 px-2.5 py-1.5 text-xs text-rose-700 dark:bg-rose-950/40 dark:text-rose-300">
                                {commentError}
                            </p>
                        )}

                        {canComment ? (
                            <form
                                onSubmit={(e) => void handlePostComment(e)}
                                className="space-y-2 border-t border-slate-100 pt-3 dark:border-slate-700/60"
                            >
                                <textarea
                                    rows={2}
                                    value={commentBody}
                                    onChange={(e) => setCommentBody(e.target.value)}
                                    placeholder="Add a note on this category…"
                                    maxLength={4000}
                                    className="w-full resize-none rounded-lg border border-slate-200 bg-white px-3 py-2 text-xs text-slate-800 focus:border-indigo-500 focus:outline-none dark:border-slate-700 dark:bg-slate-900 dark:text-slate-100"
                                />
                                <div className="flex justify-end">
                                    <button
                                        type="submit"
                                        disabled={!commentBody.trim() || posting}
                                        className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg bg-indigo-600 px-3 py-1.5 text-xs font-semibold text-white hover:bg-indigo-700 disabled:cursor-not-allowed disabled:opacity-50"
                                    >
                                        {posting ? (
                                            <Loader2 className="h-3.5 w-3.5 animate-spin" />
                                        ) : (
                                            <Send className="h-3.5 w-3.5" />
                                        )}
                                        Comment
                                    </button>
                                </div>
                            </form>
                        ) : (
                            <p className="border-t border-slate-100 pt-2 text-[11px] text-slate-400 dark:border-slate-700/60">
                                Only owners, admins, and accountants can add category comments.
                            </p>
                        )}
                    </div>
                )}

                {activeTab === 'people' && (
                    <div className="space-y-4">
                        <input
                            type="text"
                            value={shareInput}
                            onChange={(e) => setShareInput(e.target.value)}
                            placeholder="Share with…"
                            className="w-full rounded-lg border border-[#e2e8f0] bg-white px-3 py-2 text-sm text-slate-800 focus:border-indigo-500 focus:outline-none dark:border-slate-700 dark:bg-slate-800 dark:text-slate-100"
                        />
                        <div>
                            <label className="mb-1.5 block text-xs font-medium text-[#64748b] dark:text-slate-400">
                                Share link
                            </label>
                            <div className="flex items-center gap-2">
                                <input
                                    type="text"
                                    readOnly
                                    value={shareUrl}
                                    data-category-share-url
                                    className="flex-1 truncate rounded-lg border border-[#e2e8f0] bg-[#f8fafc] px-2.5 py-1.5 text-xs text-[#64748b] dark:border-slate-700 dark:bg-slate-800 dark:text-slate-300"
                                />
                                <button
                                    type="button"
                                    onClick={() => void handleCopy()}
                                    data-copy-share-link
                                    className="inline-flex shrink-0 cursor-pointer items-center gap-1 rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-xs font-semibold text-slate-700 hover:bg-slate-50 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200 dark:hover:bg-slate-700"
                                >
                                    {copied ? (
                                        <>
                                            <Check className="h-3.5 w-3.5 text-emerald-600" />
                                            Copied
                                        </>
                                    ) : (
                                        <>
                                            <Copy className="h-3.5 w-3.5" />
                                            Copy
                                        </>
                                    )}
                                </button>
                            </div>
                        </div>
                    </div>
                )}
            </div>
        </div>
    );
}
