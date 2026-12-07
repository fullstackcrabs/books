import { Head, Link, useForm, usePage } from '@inertiajs/react';
import { AlertCircle, Building2, CheckCircle2, Clock, ShieldCheck } from 'lucide-react';
import { WORKSPACE_ROLE_META } from '@/lib/constants';
import { workspacePath } from '@/types/books';
import type { SharedProps, WorkspaceRole } from '@/types/books';

export interface InvitationDetail {
    token: string;
    email: string;
    role: WorkspaceRole;
    workspace_name: string;
    workspace_slug: string;
    functional_currency: string;
    invited_by_name?: string | null;
    expires_at: string;
    status: 'pending' | 'accepted' | 'expired' | 'revoked';
}

export interface InvitationShowProps {
    invitation: InvitationDetail | null;
    error?: string | null;
}

export default function InvitationShow({ invitation, error }: InvitationShowProps) {
    const { auth } = usePage<SharedProps>().props;
    const acceptForm = useForm({});

    const handleAccept = () => {
        if (!invitation) return;
        acceptForm.post(`/invitations/${invitation.token}/accept`);
    };

    if (!invitation || error) {
        return (
            <div className="login-page">
                <Head title="Invitation Unavailable — Books" />
                <div className="login-card text-center">
                    <div className="mx-auto mb-4 flex h-14 w-14 items-center justify-center rounded-2xl bg-red-100 text-red-600 dark:bg-red-950/60 dark:text-red-400">
                        <AlertCircle className="h-7 w-7" />
                    </div>
                    <h1 className="text-xl font-bold text-slate-900 dark:text-white">Invitation unavailable</h1>
                    <p className="mt-2 text-sm text-slate-500 dark:text-slate-400">
                        {error ?? 'This invitation link is invalid, expired, or has already been revoked.'}
                    </p>
                    <Link
                        href="/login"
                        className="mt-6 inline-flex h-10 items-center justify-center rounded-xl bg-[var(--color-app-action-primary)] px-5 text-sm font-semibold text-white transition-opacity hover:opacity-95"
                    >
                        Go to Sign In
                    </Link>
                </div>
            </div>
        );
    }

    const roleMeta = WORKSPACE_ROLE_META[invitation.role];
    const emailMismatch = Boolean(auth.user) && auth.user?.email.toLowerCase() !== invitation.email.toLowerCase();

    return (
        <div className="login-page">
            <Head title={`Join ${invitation.workspace_name} — Books`} />

            <div className="login-card">
                <div className="mb-6 text-center">
                    <div className="mx-auto mb-4 flex h-14 w-14 items-center justify-center rounded-2xl bg-gradient-to-br from-[#2a9d8f] to-[#22c55e] text-white shadow-md">
                        <Building2 className="h-7 w-7" />
                    </div>
                    <p className="text-xs font-semibold tracking-wider text-[var(--color-app-action-primary)] uppercase dark:text-teal-300">
                        Workspace Invitation
                    </p>
                    <h1 className="mt-1 text-2xl font-bold break-words text-slate-900 dark:text-white">
                        {invitation.workspace_name}
                    </h1>
                    {invitation.invited_by_name && (
                        <p className="mt-1 text-sm text-slate-500 dark:text-slate-400">
                            Invited by{' '}
                            <span className="font-medium text-slate-700 dark:text-slate-200">
                                {invitation.invited_by_name}
                            </span>
                        </p>
                    )}
                </div>

                <div className="space-y-3 rounded-xl border border-slate-200 bg-slate-50/80 p-4 dark:border-slate-800 dark:bg-slate-800/50">
                    <div className="flex flex-wrap items-start justify-between gap-x-3 gap-y-1 text-xs">
                        <span className="shrink-0 text-slate-500 dark:text-slate-400">Invited email</span>
                        <span className="min-w-0 max-w-full break-all text-left font-medium sm:text-right text-slate-900 dark:text-slate-100">
                            {invitation.email}
                        </span>
                    </div>
                    <div className="flex items-center justify-between gap-3 text-xs">
                        <span className="shrink-0 text-slate-500 dark:text-slate-400">Assigned role</span>
                        <span
                            className={`inline-flex items-center gap-1 rounded-full px-2.5 py-0.5 font-semibold ${roleMeta.badgeClass}`}
                        >
                            <ShieldCheck className="h-3 w-3" />
                            {roleMeta.label}
                        </span>
                    </div>
                    <div className="flex items-center justify-between gap-3 text-xs">
                        <span className="shrink-0 text-slate-500 dark:text-slate-400">Functional currency</span>
                        <span className="font-mono font-semibold text-slate-800 dark:text-slate-200">
                            {invitation.functional_currency}
                        </span>
                    </div>
                    <p className="border-t border-slate-200/80 pt-2.5 text-xs text-slate-500 dark:border-slate-700/80 dark:text-slate-400">
                        {roleMeta.description}
                    </p>
                </div>

                {invitation.status === 'accepted' ? (
                    <div className="mt-6 text-center">
                        <div className="mb-3 inline-flex items-center gap-2 rounded-full bg-emerald-50 px-3 py-1 text-xs font-semibold text-emerald-700 dark:bg-emerald-950/60 dark:text-emerald-300">
                            <CheckCircle2 className="h-4 w-4" />
                            Already accepted
                        </div>
                        <Link
                            href={workspacePath(invitation.workspace_slug, '/transactions')}
                            className="flex min-h-11 w-full items-center justify-center rounded-xl bg-[var(--color-app-action-primary)] px-4 py-2 text-center text-sm leading-tight font-semibold break-words text-white hover:opacity-95"
                        >
                            Open {invitation.workspace_name}
                        </Link>
                    </div>
                ) : invitation.status !== 'pending' ? (
                    <div className="mt-6 rounded-xl border border-amber-200 bg-amber-50 p-3.5 text-center text-xs text-amber-800 dark:border-amber-900/60 dark:bg-amber-950/40 dark:text-amber-200">
                        <Clock className="mx-auto mb-1 h-4 w-4" />
                        This invitation is {invitation.status}. Ask a workspace admin to send a fresh invite.
                    </div>
                ) : !auth.user ? (
                    <div className="mt-6 space-y-3">
                        <p className="text-center text-xs text-slate-500 dark:text-slate-400">
                            Sign in or create an account with{' '}
                            <span className="font-medium break-all text-slate-700 dark:text-slate-200">
                                {invitation.email}
                            </span>{' '}
                            to accept.
                        </p>
                        <div className="grid grid-cols-2 gap-2.5">
                            <Link
                                href={`/login?redirect=/invitations/${invitation.token}`}
                                className="flex h-11 items-center justify-center rounded-xl bg-[var(--color-app-action-primary)] px-3 text-sm font-semibold text-white hover:opacity-95"
                            >
                                Sign in
                            </Link>
                            <Link
                                href={`/register?redirect=/invitations/${invitation.token}`}
                                className="flex h-11 items-center justify-center rounded-xl border border-slate-200 bg-white text-sm font-semibold text-slate-700 hover:bg-slate-50 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
                            >
                                Create account
                            </Link>
                        </div>
                    </div>
                ) : (
                    <div className="mt-6 space-y-3">
                        {emailMismatch && (
                            <div className="rounded-xl border border-amber-200 bg-amber-50 px-3.5 py-2.5 text-xs text-amber-800 dark:border-amber-900/60 dark:bg-amber-950/40 dark:text-amber-200">
                                Signed in as <strong className="break-all">{auth.user.email}</strong>, while this invite
                                was sent to <strong className="break-all">{invitation.email}</strong>.
                            </div>
                        )}
                        <button
                            type="button"
                            disabled={acceptForm.processing || emailMismatch}
                            onClick={handleAccept}
                            className="flex min-h-11 w-full items-center justify-center rounded-xl bg-gradient-to-r from-[var(--color-app-action-primary)] to-[var(--color-app-action-primary-end)] px-4 py-2 text-center text-sm leading-tight font-semibold break-words text-white shadow-sm transition-opacity hover:opacity-95 disabled:cursor-not-allowed disabled:opacity-60"
                        >
                            {acceptForm.processing
                                ? 'Joining workspace...'
                                : `Accept & join ${invitation.workspace_name}`}
                        </button>
                    </div>
                )}
            </div>
        </div>
    );
}
