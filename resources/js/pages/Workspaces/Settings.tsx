import { useEffect, useMemo, useState } from 'react';
import type { FormEvent } from 'react';
import { Head, router, useForm, usePage } from '@inertiajs/react';
import {
    Building2,
    Check,
    ChevronDown,
    ChevronUp,
    Copy,
    FolderGit2,
    History,
    KeyRound,
    Plus,
    RefreshCw,
    RotateCcw,
    Settings,
    ShieldCheck,
    Sparkles,
    Trash2,
    UserPlus,
    Users,
    Webhook,
} from 'lucide-react';
import { AiSettingsTab } from '@/components/settings/AiSettingsTab';
import { ConfirmModal } from '@/components/shared/ConfirmModal';
import { Combobox } from '@/components/ui/Combobox';
import { Modal } from '@/components/ui/Modal';
import { MultiCheckboxCombobox } from '@/components/ui/MultiCheckboxCombobox';
import { useToast } from '@/components/ui/Toast';
import { AppLayout } from '@/layouts/AppLayout';
import { COMMON_TIMEZONES, SUPPORTED_CURRENCIES, WEBHOOK_EVENT_OPTIONS, WORKSPACE_ROLE_META } from '@/lib/constants';
import { getCsrfHeaders } from '@/lib/csrf';
import { WORKSPACE_ROLES, canManageWorkspace, workspacePath } from '@/types/books';
import type {
    AccountOptionSummary,
    CategoryMappingItem,
    SharedProps,
    WebhookDeliveryItem,
    WebhookEndpointItem,
    WorkspaceApiTokenItem,
    WorkspaceInvitation,
    WorkspaceMember,
    WorkspaceRole,
} from '@/types/books';

export type SettingsTab = 'general' | 'members' | 'mappings' | 'webhooks' | 'tokens' | 'ai';

export interface WorkspaceSettingsProps {
    initialTab?: SettingsTab;
    hasPostedJournals?: boolean;
    fiscalYearStartMonth?: number;
    members?: WorkspaceMember[];
    invitations?: WorkspaceInvitation[];
    categoryMappings?: CategoryMappingItem[];
    accounts?: AccountOptionSummary[];
    webhooks?: WebhookEndpointItem[];
    apiTokens?: WorkspaceApiTokenItem[];
    initialWebhookDeliveries?: Record<string, WebhookDeliveryItem[]>;
    initialExpandedWebhookId?: string | null;
}

const MONTHS = [
    { value: '1', label: 'January' },
    { value: '2', label: 'February' },
    { value: '3', label: 'March' },
    { value: '4', label: 'April' },
    { value: '5', label: 'May' },
    { value: '6', label: 'June' },
    { value: '7', label: 'July' },
    { value: '8', label: 'August' },
    { value: '9', label: 'September' },
    { value: '10', label: 'October' },
    { value: '11', label: 'November' },
    { value: '12', label: 'December' },
];

const EMPTY_MEMBERS: WorkspaceMember[] = [];
const EMPTY_INVITATIONS: WorkspaceInvitation[] = [];
const EMPTY_MAPPINGS: CategoryMappingItem[] = [];
const EMPTY_ACCOUNTS: AccountOptionSummary[] = [];
const EMPTY_WEBHOOKS: WebhookEndpointItem[] = [];
const EMPTY_API_TOKENS: WorkspaceApiTokenItem[] = [];
const EMPTY_DELIVERIES_MAP: Record<string, WebhookDeliveryItem[]> = {};

type ApiErrorPayload = {
    message?: string;
    error?: string;
};

async function readMachineJson<T extends object>(res: Response, fallback: string): Promise<T> {
    const payload = (await res.json().catch(() => null)) as (T & ApiErrorPayload) | null;
    if (!res.ok) {
        throw new Error(payload?.message ?? payload?.error ?? `${fallback} (HTTP ${res.status})`);
    }
    return (payload ?? {}) as T;
}

function requestErrorMessage(error: unknown, fallback: string): string {
    return error instanceof Error && error.message ? error.message : fallback;
}

function webhookSecretPreview(hook: WebhookEndpointItem): string | null {
    if (hook.secret_preview) return hook.secret_preview;
    if (hook.secret_last4) return `••••${hook.secret_last4}`;
    return hook.secret_set ? 'set' : null;
}

export default function WorkspaceSettings({
    initialTab = 'general',
    hasPostedJournals = false,
    fiscalYearStartMonth = 1,
    members = EMPTY_MEMBERS,
    invitations = EMPTY_INVITATIONS,
    categoryMappings = EMPTY_MAPPINGS,
    accounts = EMPTY_ACCOUNTS,
    webhooks = EMPTY_WEBHOOKS,
    apiTokens = EMPTY_API_TOKENS,
    initialWebhookDeliveries = EMPTY_DELIVERIES_MAP,
    initialExpandedWebhookId = null,
}: WorkspaceSettingsProps) {
    const { auth, workspace } = usePage<SharedProps>().props;
    const { showToast } = useToast();
    const [activeTab, setActiveTab] = useState<SettingsTab>(initialTab);

    const [inviteModalOpen, setInviteModalOpen] = useState(false);
    const [memberToRemove, setMemberToRemove] = useState<WorkspaceMember | null>(null);
    const [inviteToRevoke, setInviteToRevoke] = useState<WorkspaceInvitation | null>(null);
    const [webhookModalOpen, setWebhookModalOpen] = useState(false);
    const [webhookToDelete, setWebhookToDelete] = useState<WebhookEndpointItem | null>(null);
    const [webhookList, setWebhookList] = useState<WebhookEndpointItem[]>(webhooks);
    const [webhookUrl, setWebhookUrl] = useState('');
    const [webhookEvents, setWebhookEvents] = useState<string[]>(['journal.posted', 'reconciliation.finalized']);
    const [webhookSubmitting, setWebhookSubmitting] = useState(false);
    const [webhookBusyId, setWebhookBusyId] = useState<string | null>(null);
    const [webhookFormError, setWebhookFormError] = useState<string | null>(null);
    const [newlyCreatedWebhookSecret, setNewlyCreatedWebhookSecret] = useState<{
        id: string;
        url: string;
        secret: string;
    } | null>(null);
    const [copiedId, setCopiedId] = useState<string | null>(null);

    // Workspace API Tokens (owner/admin only, scoped to tax:read for buwiz-forms)
    const [tokenList, setTokenList] = useState<WorkspaceApiTokenItem[]>(apiTokens);
    const [tokenModalOpen, setTokenModalOpen] = useState(false);
    const [tokenName, setTokenName] = useState('');
    const [tokenBusy, setTokenBusy] = useState(false);
    const [newlyCreatedToken, setNewlyCreatedToken] = useState<{ name: string; plaintext: string } | null>(null);
    const [tokenToRevoke, setTokenToRevoke] = useState<WorkspaceApiTokenItem | null>(null);
    const [expandedWebhookId, setExpandedWebhookId] = useState<string | null>(initialExpandedWebhookId);
    const [deliveriesByHook, setDeliveriesByHook] =
        useState<Record<string, WebhookDeliveryItem[]>>(initialWebhookDeliveries);
    const [loadingDeliveriesId, setLoadingDeliveriesId] = useState<string | null>(null);
    const [replayingDeliveryId, setReplayingDeliveryId] = useState<string | null>(null);

    const slug = workspace?.slug ?? '';
    const canManage = workspace ? canManageWorkspace(workspace.role) : false;

    useEffect(() => {
        setTokenList(apiTokens);
    }, [apiTokens]);

    useEffect(() => {
        setWebhookList(webhooks);
    }, [webhooks]);

    useEffect(() => {
        if (activeTab !== 'tokens' || !canManage || !slug || apiTokens.length > 0) return;
        let cancelled = false;
        void fetch(workspacePath(slug, '/api-tokens'), {
            credentials: 'same-origin',
            headers: { Accept: 'application/json' },
        })
            .then((res) => (res.ok ? (res.json() as Promise<{ api_tokens?: WorkspaceApiTokenItem[] }>) : null))
            .then((data) => {
                if (!cancelled && data?.api_tokens) {
                    setTokenList(data.api_tokens);
                }
            })
            .catch(() => {});
        return () => {
            cancelled = true;
        };
    }, [activeTab, canManage, slug, apiTokens.length]);

    const generalForm = useForm({
        name: workspace?.name ?? '',
        functional_currency: workspace?.functional_currency ?? 'PHP',
        timezone: workspace?.timezone ?? 'Asia/Manila',
        fiscal_year_start_month: String(fiscalYearStartMonth),
    });

    const inviteForm = useForm({
        email: '',
        role: 'bookkeeper' as WorkspaceRole,
    });

    const [mappingDrafts, setMappingDrafts] = useState<Record<string, string>>(() => {
        const init: Record<string, string> = {};
        for (const item of categoryMappings) {
            init[item.mapping_key] = item.account_id ?? '';
        }
        return init;
    });

    useEffect(() => {
        const next: Record<string, string> = {};
        for (const item of categoryMappings) {
            next[item.mapping_key] = item.account_id ?? '';
        }
        setMappingDrafts(next);
    }, [categoryMappings]);
    const [savingMappings, setSavingMappings] = useState(false);

    const currencyOptions = useMemo(
        () =>
            SUPPORTED_CURRENCIES.map((c) => ({
                value: c.code,
                label: `${c.code} — ${c.name}`,
                sublabel: `${c.symbol} · ${c.minorUnits} decimals`,
            })),
        [],
    );

    const timezoneOptions = COMMON_TIMEZONES;

    const accountOptions = useMemo(
        () =>
            accounts.map((acc) => ({
                value: acc.id,
                label: acc.account_number ? `${acc.account_number} · ${acc.name}` : acc.name,
                sublabel: acc.account_type,
            })),
        [accounts],
    );

    const webhookEventOptions = useMemo(
        () =>
            WEBHOOK_EVENT_OPTIONS.map((ev) => ({
                value: ev.value,
                label: ev.label,
            })),
        [],
    );

    const roleSelectOptions = useMemo(
        () =>
            WORKSPACE_ROLES.filter((r) => r !== 'owner' || workspace?.role === 'owner').map((r) => ({
                value: r,
                label: WORKSPACE_ROLE_META[r].label,
                sublabel: WORKSPACE_ROLE_META[r].description,
            })),
        [workspace?.role],
    );

    const handleSaveGeneral = (e: FormEvent) => {
        e.preventDefault();
        if (!slug) return;
        generalForm.transform((data) => {
            const month = Number.parseInt(data.fiscal_year_start_month, 10);
            return {
                name: data.name,
                functional_currency: data.functional_currency,
                timezone: data.timezone,
                ...(Number.isInteger(month) && month >= 1 && month <= 12 ? { fiscal_year_start_month: month } : {}),
            };
        });
        generalForm.patch(workspacePath(slug, '/settings'), {
            preserveScroll: true,
            onSuccess: () => showToast('Workspace settings saved', { icon: 'success' }),
        });
    };

    const handleInviteSubmit = (e: FormEvent) => {
        e.preventDefault();
        if (!slug) return;
        inviteForm.post(workspacePath(slug, '/invitations'), {
            preserveScroll: true,
            onSuccess: () => {
                inviteForm.reset();
                setInviteModalOpen(false);
                showToast('Invitation sent', { icon: 'send' });
            },
        });
    };

    const handleRoleChange = (member: WorkspaceMember, nextRole: WorkspaceRole) => {
        if (!slug || member.role === nextRole) return;
        router.patch(
            workspacePath(slug, `/members/${member.id}`),
            { role: nextRole },
            {
                preserveScroll: true,
                onSuccess: () => showToast(`Updated ${member.name}'s role`, { icon: 'success' }),
            },
        );
    };

    const handleRemoveMember = () => {
        if (!slug || !memberToRemove) return;
        router.delete(workspacePath(slug, `/members/${memberToRemove.id}`), {
            preserveScroll: true,
            onSuccess: () => {
                setMemberToRemove(null);
                showToast('Member removed from workspace', { icon: 'info' });
            },
        });
    };

    const handleRevokeInvite = () => {
        if (!slug || !inviteToRevoke) return;
        router.delete(workspacePath(slug, `/invitations/${inviteToRevoke.id}`), {
            preserveScroll: true,
            onSuccess: () => {
                setInviteToRevoke(null);
                showToast('Invitation revoked', { icon: 'info' });
            },
        });
    };

    const handleCopyText = async (id: string, text: string, label: string) => {
        try {
            await navigator.clipboard.writeText(text);
            setCopiedId(id);
            showToast(`${label} copied`, { icon: 'success', duration: 2500 });
            window.setTimeout(() => setCopiedId((prev) => (prev === id ? null : prev)), 2000);
        } catch {
            showToast('Unable to copy to clipboard', { icon: 'error' });
        }
    };

    const handleSaveMappings = () => {
        if (!slug) return;
        setSavingMappings(true);
        router.put(
            workspacePath(slug, '/settings/category-mappings'),
            { mappings: mappingDrafts },
            {
                preserveScroll: true,
                onFinish: () => setSavingMappings(false),
                onSuccess: () => showToast('Category mappings saved', { icon: 'success' }),
            },
        );
    };

    const handleCreateWebhook = async (e: FormEvent) => {
        e.preventDefault();
        if (!slug || !canManage || webhookSubmitting) return;
        const url = webhookUrl.trim();
        if (!url || webhookEvents.length === 0) return;
        setWebhookSubmitting(true);
        setWebhookFormError(null);
        try {
            const res = await fetch(workspacePath(slug, '/webhooks'), {
                method: 'POST',
                credentials: 'same-origin',
                headers: {
                    'Content-Type': 'application/json',
                    Accept: 'application/json',
                    ...getCsrfHeaders(),
                },
                body: JSON.stringify({ url, events: webhookEvents }),
            });
            const data = await readMachineJson<{ endpoint?: WebhookEndpointItem; signing_secret?: string }>(
                res,
                'Could not create webhook endpoint',
            );
            if (!data.endpoint) throw new Error('Webhook endpoint was not returned by the server');
            setWebhookList((prev) => [data.endpoint as WebhookEndpointItem, ...prev]);
            if (data.signing_secret) {
                setNewlyCreatedWebhookSecret({
                    id: data.endpoint.id,
                    url: data.endpoint.url,
                    secret: data.signing_secret,
                });
            }
            setWebhookUrl('');
            setWebhookEvents(['journal.posted', 'reconciliation.finalized']);
            setWebhookModalOpen(false);
            showToast('Webhook endpoint created — copy the signing secret now', { icon: 'success' });
        } catch (error) {
            const message = requestErrorMessage(error, 'Could not create webhook endpoint');
            setWebhookFormError(message);
            showToast(message, { icon: 'error' });
        } finally {
            setWebhookSubmitting(false);
        }
    };

    const handleToggleWebhook = async (hook: WebhookEndpointItem) => {
        if (!slug || !canManage || webhookBusyId) return;
        setWebhookBusyId(hook.id);
        try {
            const res = await fetch(workspacePath(slug, `/webhooks/${hook.id}`), {
                method: 'PATCH',
                credentials: 'same-origin',
                headers: {
                    'Content-Type': 'application/json',
                    Accept: 'application/json',
                    ...getCsrfHeaders(),
                },
                body: JSON.stringify({ is_active: !hook.is_active }),
            });
            const data = await readMachineJson<{ endpoint?: WebhookEndpointItem }>(
                res,
                'Could not update webhook endpoint',
            );
            const updated = data.endpoint ?? { ...hook, is_active: !hook.is_active };
            setWebhookList((prev) => prev.map((item) => (item.id === hook.id ? updated : item)));
            showToast(updated.is_active ? 'Webhook resumed' : 'Webhook paused', { icon: 'info' });
        } catch (error) {
            showToast(requestErrorMessage(error, 'Could not update webhook endpoint'), { icon: 'error' });
        } finally {
            setWebhookBusyId(null);
        }
    };

    const handleDeleteWebhook = async () => {
        if (!slug || !canManage || !webhookToDelete || webhookBusyId) return;
        const deleting = webhookToDelete;
        setWebhookBusyId(deleting.id);
        try {
            const res = await fetch(workspacePath(slug, `/webhooks/${deleting.id}`), {
                method: 'DELETE',
                credentials: 'same-origin',
                headers: {
                    'Content-Type': 'application/json',
                    Accept: 'application/json',
                    ...getCsrfHeaders(),
                },
            });
            await readMachineJson<{ endpoint?: WebhookEndpointItem }>(res, 'Could not delete webhook endpoint');
            setWebhookList((prev) => prev.filter((item) => item.id !== deleting.id));
            setDeliveriesByHook((prev) => {
                const next = { ...prev };
                delete next[deleting.id];
                return next;
            });
            if (expandedWebhookId === deleting.id) setExpandedWebhookId(null);
            setNewlyCreatedWebhookSecret((prev) => (prev?.id === deleting.id ? null : prev));
            setWebhookToDelete(null);
            showToast('Webhook removed; delivery history is preserved', { icon: 'info' });
        } catch (error) {
            showToast(requestErrorMessage(error, 'Could not delete webhook endpoint'), { icon: 'error' });
        } finally {
            setWebhookBusyId(null);
        }
    };

    const loadWebhookDeliveries = async (hookId: string) => {
        if (!slug || !canManage) return;
        setLoadingDeliveriesId(hookId);
        try {
            const res = await fetch(workspacePath(slug, `/webhooks/${hookId}/deliveries`), {
                credentials: 'same-origin',
                headers: { Accept: 'application/json' },
            });
            const data = await readMachineJson<{ deliveries?: WebhookDeliveryItem[] }>(
                res,
                'Could not load webhook deliveries',
            );
            setDeliveriesByHook((prev) => ({
                ...prev,
                [hookId]: data.deliveries ?? [],
            }));
        } catch (error) {
            showToast(requestErrorMessage(error, 'Could not load webhook deliveries'), { icon: 'error' });
        } finally {
            setLoadingDeliveriesId(null);
        }
    };

    const handleToggleDeliveries = (hookId: string) => {
        if (!canManage) return;
        if (expandedWebhookId === hookId) {
            setExpandedWebhookId(null);
            return;
        }
        setExpandedWebhookId(hookId);
        if (!deliveriesByHook[hookId]) {
            void loadWebhookDeliveries(hookId);
        }
    };

    const handleReplayDelivery = async (hook: WebhookEndpointItem, delivery: WebhookDeliveryItem) => {
        if (!slug || !canManage || !hook.is_active || delivery.status === 'pending') return;
        const hookId = hook.id;
        const deliveryId = delivery.id;
        setReplayingDeliveryId(deliveryId);
        try {
            const res = await fetch(workspacePath(slug, `/webhooks/${hookId}/deliveries/${deliveryId}/replay`), {
                method: 'POST',
                credentials: 'same-origin',
                headers: {
                    'Content-Type': 'application/json',
                    Accept: 'application/json',
                    ...getCsrfHeaders(),
                },
                body: '{}',
            });
            const data = await readMachineJson<{ delivery?: WebhookDeliveryItem }>(
                res,
                'Could not replay webhook delivery',
            );
            if (data.delivery) {
                const updated = data.delivery;
                setDeliveriesByHook((prev) => ({
                    ...prev,
                    [hookId]: (prev[hookId] ?? []).map((d) => (d.id === deliveryId ? updated : d)),
                }));
            } else {
                await loadWebhookDeliveries(hookId);
            }
            showToast('Webhook delivery queued for replay', { icon: 'success' });
        } catch (error) {
            showToast(requestErrorMessage(error, 'Could not replay webhook delivery'), { icon: 'error' });
        } finally {
            setReplayingDeliveryId(null);
        }
    };

    const handleCreateApiToken = async (e: FormEvent) => {
        e.preventDefault();
        if (!slug || !canManage || !tokenName.trim()) return;
        setTokenBusy(true);
        try {
            const res = await fetch(workspacePath(slug, '/api-tokens'), {
                method: 'POST',
                credentials: 'same-origin',
                headers: {
                    'Content-Type': 'application/json',
                    Accept: 'application/json',
                    ...getCsrfHeaders(),
                },
                body: JSON.stringify({
                    name: tokenName.trim(),
                    scopes: ['tax:read'],
                }),
            });
            if (!res.ok) throw new Error(`HTTP ${res.status}`);
            const data = (await res.json()) as { token?: WorkspaceApiTokenItem; plaintext_token?: string };
            if (data.token) {
                setTokenList((prev) => [data.token as WorkspaceApiTokenItem, ...prev]);
            }
            if (data.plaintext_token) {
                setNewlyCreatedToken({ name: tokenName.trim(), plaintext: data.plaintext_token });
            }
            setTokenName('');
            setTokenModalOpen(false);
            showToast('API token created — copy it now', { icon: 'success' });
        } catch {
            showToast('Could not create API token', { icon: 'error' });
        } finally {
            setTokenBusy(false);
        }
    };

    const handleRevokeApiToken = async () => {
        if (!slug || !canManage || !tokenToRevoke) return;
        setTokenBusy(true);
        try {
            const res = await fetch(workspacePath(slug, `/api-tokens/${tokenToRevoke.id}`), {
                method: 'DELETE',
                credentials: 'same-origin',
                headers: {
                    Accept: 'application/json',
                    ...getCsrfHeaders(),
                },
            });
            if (!res.ok) throw new Error(`HTTP ${res.status}`);
            const data = (await res.json()) as { api_token?: WorkspaceApiTokenItem };
            setTokenList((prev) =>
                prev.map((t) =>
                    t.id === tokenToRevoke.id ? (data.api_token ?? { ...t, revoked_at: new Date().toISOString() }) : t,
                ),
            );
            setTokenToRevoke(null);
            showToast('API token revoked', { icon: 'info' });
        } catch {
            showToast('Could not revoke API token', { icon: 'error' });
        } finally {
            setTokenBusy(false);
        }
    };

    const activeTokenCount = useMemo(() => tokenList.filter((t) => !t.revoked_at).length, [tokenList]);

    const tabs: Array<{ id: SettingsTab; label: string; icon: typeof Settings; count?: number }> = [
        { id: 'general', label: 'General', icon: Settings },
        { id: 'members', label: 'Members & Invites', icon: Users, count: members.length },
        { id: 'mappings', label: 'Category Mappings', icon: FolderGit2, count: categoryMappings.length },
        { id: 'webhooks', label: 'Webhooks', icon: Webhook, count: webhookList.length },
        ...(canManage ? [{ id: 'tokens' as const, label: 'API Tokens', icon: KeyRound, count: activeTokenCount }] : []),
        ...(canManage ? [{ id: 'ai' as const, label: 'AI', icon: Sparkles }] : []),
    ];

    const roleMeta = workspace ? WORKSPACE_ROLE_META[workspace.role] : null;

    return (
        <AppLayout>
            <Head title={`Settings — ${workspace?.name ?? 'Workspace'} — Books`} />

            <div className="books-header-gradient px-6 py-6 text-white">
                <div className="mx-auto flex max-w-5xl flex-wrap items-center justify-between gap-4">
                    <div className="flex items-center gap-3.5">
                        <div className="flex h-12 w-12 items-center justify-center rounded-xl bg-white/15 backdrop-blur-xs">
                            <Building2 className="h-6 w-6 text-white" />
                        </div>
                        <div>
                            <div className="flex flex-wrap items-center gap-2">
                                <h1 className="text-xl font-bold tracking-tight">
                                    {workspace?.name ?? 'Workspace'} Settings
                                </h1>
                                {workspace && (
                                    <span className="rounded-full bg-white/20 px-2.5 py-0.5 font-mono text-xs font-semibold">
                                        {workspace.functional_currency}
                                    </span>
                                )}
                                {roleMeta && (
                                    <span className="rounded-full bg-white/15 px-2.5 py-0.5 text-xs font-medium">
                                        {roleMeta.label}
                                    </span>
                                )}
                            </div>
                            <p className="mt-0.5 font-mono text-xs text-white/80">
                                {slug ? `/w/${slug}` : ''} · {workspace?.timezone ?? 'Asia/Manila'}
                            </p>
                        </div>
                    </div>
                </div>
            </div>

            <div className="mx-auto max-w-5xl px-4 py-6 sm:px-6">
                <div
                    role="tablist"
                    aria-label="Workspace settings sections"
                    className="scroll-x mb-6 flex gap-1 rounded-xl border border-slate-200 bg-white p-1 dark:border-slate-800 dark:bg-slate-900"
                >
                    {tabs.map((tab) => {
                        const Icon = tab.icon;
                        const active = activeTab === tab.id;
                        return (
                            <button
                                key={tab.id}
                                type="button"
                                role="tab"
                                aria-selected={active}
                                onClick={() => setActiveTab(tab.id)}
                                className={`flex shrink-0 items-center gap-2 rounded-lg px-3.5 py-2 text-xs font-semibold transition-all ${
                                    active
                                        ? 'bg-emerald-50 text-[#1f7a6f] shadow-2xs dark:bg-emerald-950/60 dark:text-emerald-300'
                                        : 'text-slate-600 hover:bg-slate-100 hover:text-slate-900 dark:text-slate-400 dark:hover:bg-slate-800 dark:hover:text-slate-200'
                                }`}
                            >
                                <Icon className="h-4 w-4" />
                                <span>{tab.label}</span>
                                {tab.count !== undefined && (
                                    <span className="rounded-full bg-slate-100 px-1.5 py-0.5 text-[10px] font-semibold text-slate-600 tabular-figures dark:bg-slate-800 dark:text-slate-300">
                                        {tab.count}
                                    </span>
                                )}
                            </button>
                        );
                    })}
                </div>

                {activeTab === 'general' && (
                    <section className="rounded-2xl border border-slate-200 bg-white p-6 shadow-2xs dark:border-slate-800 dark:bg-slate-900">
                        <div className="mb-5">
                            <h2 className="text-base font-semibold text-slate-900 dark:text-white">
                                General Workspace Profile
                            </h2>
                            <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
                                Configure workspace identity, reporting currency, timezone, and fiscal calendar.
                            </p>
                        </div>

                        <form onSubmit={handleSaveGeneral} className="space-y-5">
                            <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                                <div>
                                    <label
                                        htmlFor="settings-name"
                                        className="mb-1.5 block text-xs font-semibold text-slate-700 dark:text-slate-300"
                                    >
                                        Workspace Name
                                    </label>
                                    <input
                                        id="settings-name"
                                        type="text"
                                        disabled={!canManage}
                                        value={generalForm.data.name}
                                        onChange={(e) => generalForm.setData('name', e.target.value)}
                                        className="w-full rounded-lg border border-slate-200 bg-white px-3 py-2 text-sm text-slate-900 focus:border-[#2a9d8f] focus:ring-2 focus:ring-[#2a9d8f]/15 focus:outline-none disabled:opacity-60 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
                                    />
                                    {generalForm.errors.name && (
                                        <p className="mt-1 text-xs text-red-600">{generalForm.errors.name}</p>
                                    )}
                                </div>

                                <div>
                                    <label className="mb-1.5 block text-xs font-semibold text-slate-700 dark:text-slate-300">
                                        URL Scope
                                    </label>
                                    <div className="flex h-10 items-center rounded-lg border border-slate-200 bg-slate-50 px-3 font-mono text-xs text-slate-600 dark:border-slate-800 dark:bg-slate-800/60 dark:text-slate-300">
                                        /w/{slug}
                                    </div>
                                </div>
                            </div>

                            <div className="grid grid-cols-1 gap-4 sm:grid-cols-3">
                                <div>
                                    <label className="mb-1.5 block text-xs font-semibold text-slate-700 dark:text-slate-300">
                                        Functional Currency
                                    </label>
                                    <Combobox
                                        options={currencyOptions}
                                        value={generalForm.data.functional_currency}
                                        ariaLabel="Functional currency"
                                        onChange={(val) => generalForm.setData('functional_currency', val)}
                                        disabled={!canManage || hasPostedJournals}
                                    />
                                    {hasPostedJournals && (
                                        <p className="mt-1 text-[11px] text-amber-600 dark:text-amber-400">
                                            Locked once journal entries have been posted.
                                        </p>
                                    )}
                                </div>

                                <div>
                                    <label className="mb-1.5 block text-xs font-semibold text-slate-700 dark:text-slate-300">
                                        Timezone
                                    </label>
                                    <Combobox
                                        options={timezoneOptions}
                                        value={generalForm.data.timezone}
                                        ariaLabel="Timezone"
                                        onChange={(val) => generalForm.setData('timezone', val)}
                                        disabled={!canManage}
                                    />
                                </div>

                                <div>
                                    <label className="mb-1.5 block text-xs font-semibold text-slate-700 dark:text-slate-300">
                                        Fiscal Year Start
                                    </label>
                                    <Combobox
                                        options={MONTHS}
                                        value={generalForm.data.fiscal_year_start_month}
                                        ariaLabel="Fiscal year start month"
                                        onChange={(val) => generalForm.setData('fiscal_year_start_month', val)}
                                        disabled={!canManage}
                                    />
                                </div>
                            </div>

                            {canManage && (
                                <div className="flex justify-end border-t border-slate-100 pt-4 dark:border-slate-800">
                                    <button
                                        type="submit"
                                        disabled={generalForm.processing}
                                        className="flex h-10 items-center justify-center rounded-xl bg-[#2a9d8f] px-5 text-sm font-semibold text-white transition-colors hover:bg-[#23867a] disabled:opacity-60"
                                    >
                                        {generalForm.processing ? 'Saving...' : 'Save Changes'}
                                    </button>
                                </div>
                            )}
                        </form>
                    </section>
                )}

                {activeTab === 'members' && (
                    <div className="space-y-6">
                        <section className="rounded-2xl border border-slate-200 bg-white shadow-2xs dark:border-slate-800 dark:bg-slate-900">
                            <div className="flex flex-wrap items-center justify-between gap-3 border-b border-slate-100 px-6 py-4 dark:border-slate-800">
                                <div>
                                    <h2 className="text-base font-semibold text-slate-900 dark:text-white">
                                        Team Members
                                    </h2>
                                    <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
                                        5 workspace roles: Owner, Admin, Accountant, Bookkeeper, and Viewer.
                                    </p>
                                </div>
                                {canManage && (
                                    <button
                                        type="button"
                                        onClick={() => setInviteModalOpen(true)}
                                        className="flex h-9 items-center gap-2 rounded-xl bg-[#2a9d8f] px-3.5 text-xs font-semibold text-white transition-colors hover:bg-[#23867a]"
                                    >
                                        <UserPlus className="h-4 w-4" />
                                        Invite Member
                                    </button>
                                )}
                            </div>

                            <div className="scroll-x-shadow">
                                <table className="w-full min-w-[600px] text-left text-sm">
                                    <thead>
                                        <tr className="border-b border-slate-100 text-[11px] font-semibold tracking-wider text-slate-400 uppercase dark:border-slate-800">
                                            <th className="px-6 py-3">Member</th>
                                            <th className="px-4 py-3">Role</th>
                                            <th className="px-4 py-3">Joined</th>
                                            {canManage && <th className="px-6 py-3 text-right">Actions</th>}
                                        </tr>
                                    </thead>
                                    <tbody className="divide-y divide-slate-100 dark:divide-slate-800">
                                        {members.map((member) => {
                                            const meta = WORKSPACE_ROLE_META[member.role];
                                            const isSelf = auth.user?.id === member.user_id;
                                            const isOwner = member.role === 'owner';
                                            return (
                                                <tr
                                                    key={member.id}
                                                    className="hover:bg-slate-50/70 dark:hover:bg-slate-800/40"
                                                >
                                                    <td className="px-6 py-3.5">
                                                        <div className="flex items-center gap-3">
                                                            <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-full bg-emerald-100 text-xs font-semibold text-emerald-700 dark:bg-emerald-950 dark:text-emerald-300">
                                                                {member.name.charAt(0).toUpperCase()}
                                                            </div>
                                                            <div className="min-w-0">
                                                                <div className="flex items-center gap-1.5 font-medium text-slate-900 dark:text-slate-100">
                                                                    <span className="truncate">{member.name}</span>
                                                                    {isSelf && (
                                                                        <span className="rounded bg-slate-100 px-1.5 py-0.5 text-[10px] font-semibold text-slate-500 dark:bg-slate-800 dark:text-slate-400">
                                                                            You
                                                                        </span>
                                                                    )}
                                                                </div>
                                                                <div className="truncate text-xs text-slate-500 dark:text-slate-400">
                                                                    {member.email}
                                                                </div>
                                                            </div>
                                                        </div>
                                                    </td>
                                                    <td className="px-4 py-3.5">
                                                        {canManage &&
                                                        !isSelf &&
                                                        (!isOwner || workspace?.role === 'owner') ? (
                                                            <div className="w-44">
                                                                <Combobox
                                                                    options={roleSelectOptions}
                                                                    value={member.role}
                                                                    ariaLabel={`Workspace role for ${member.name}`}
                                                                    onChange={(val) =>
                                                                        handleRoleChange(member, val as WorkspaceRole)
                                                                    }
                                                                    triggerClassName="h-8 text-xs"
                                                                />
                                                            </div>
                                                        ) : (
                                                            <span
                                                                className={`inline-flex items-center gap-1 rounded-full px-2.5 py-0.5 text-xs font-semibold ${meta.badgeClass}`}
                                                            >
                                                                <ShieldCheck className="h-3 w-3" />
                                                                {meta.label}
                                                            </span>
                                                        )}
                                                    </td>
                                                    <td className="px-4 py-3.5 text-xs text-slate-500 tabular-figures dark:text-slate-400">
                                                        {member.joined_at}
                                                    </td>
                                                    {canManage && (
                                                        <td className="px-6 py-3.5 text-right">
                                                            {!isSelf && !isOwner && (
                                                                <button
                                                                    type="button"
                                                                    onClick={() => setMemberToRemove(member)}
                                                                    className="inline-flex h-8 w-8 items-center justify-center rounded-lg text-slate-400 transition-colors hover:bg-red-50 hover:text-red-600 dark:hover:bg-red-950/40 dark:hover:text-red-400"
                                                                    aria-label={`Remove ${member.name}`}
                                                                >
                                                                    <Trash2 className="h-4 w-4" />
                                                                </button>
                                                            )}
                                                        </td>
                                                    )}
                                                </tr>
                                            );
                                        })}
                                    </tbody>
                                </table>
                            </div>
                        </section>

                        <section className="rounded-2xl border border-slate-200 bg-white shadow-2xs dark:border-slate-800 dark:bg-slate-900">
                            <div className="border-b border-slate-100 px-6 py-4 dark:border-slate-800">
                                <h3 className="text-sm font-semibold text-slate-900 dark:text-white">
                                    Pending Invitations ({invitations.length})
                                </h3>
                            </div>
                            {invitations.length === 0 ? (
                                <div className="px-6 py-8 text-center text-xs text-slate-400">
                                    No pending invitations.
                                </div>
                            ) : (
                                <div className="divide-y divide-slate-100 dark:divide-slate-800">
                                    {invitations.map((invite) => {
                                        const meta = WORKSPACE_ROLE_META[invite.role];
                                        const inviteUrl =
                                            invite.invite_url ??
                                            (invite.token
                                                ? typeof window !== 'undefined'
                                                    ? `${window.location.origin}/invitations/${invite.token}`
                                                    : `/invitations/${invite.token}`
                                                : null);
                                        return (
                                            <div
                                                key={invite.id}
                                                className="flex flex-wrap items-center justify-between gap-3 px-6 py-3.5"
                                            >
                                                <div className="min-w-0">
                                                    <div className="flex items-center gap-2">
                                                        <span className="truncate text-sm font-medium text-slate-900 dark:text-slate-100">
                                                            {invite.email}
                                                        </span>
                                                        <span
                                                            className={`rounded-full px-2 py-0.5 text-[11px] font-semibold ${meta.badgeClass}`}
                                                        >
                                                            {meta.label}
                                                        </span>
                                                    </div>
                                                    <p className="mt-0.5 text-xs text-slate-500 tabular-figures dark:text-slate-400">
                                                        Expires {invite.expires_at}
                                                    </p>
                                                </div>
                                                <div className="flex items-center gap-2">
                                                    {inviteUrl && (
                                                        <button
                                                            type="button"
                                                            onClick={() =>
                                                                void handleCopyText(invite.id, inviteUrl, 'Invite link')
                                                            }
                                                            className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-slate-200 px-2.5 text-xs font-medium text-slate-700 hover:bg-slate-50 dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-800"
                                                        >
                                                            {copiedId === invite.id ? (
                                                                <Check className="h-3.5 w-3.5 text-emerald-600" />
                                                            ) : (
                                                                <Copy className="h-3.5 w-3.5" />
                                                            )}
                                                            Copy link
                                                        </button>
                                                    )}
                                                    {canManage && (
                                                        <button
                                                            type="button"
                                                            onClick={() => setInviteToRevoke(invite)}
                                                            className="inline-flex h-8 items-center rounded-lg px-2.5 text-xs font-medium text-red-600 hover:bg-red-50 dark:text-red-400 dark:hover:bg-red-950/40"
                                                        >
                                                            Revoke
                                                        </button>
                                                    )}
                                                </div>
                                            </div>
                                        );
                                    })}
                                </div>
                            )}
                        </section>
                    </div>
                )}

                {activeTab === 'mappings' && (
                    <section className="rounded-2xl border border-slate-200 bg-white shadow-2xs dark:border-slate-800 dark:bg-slate-900">
                        <div className="flex flex-wrap items-center justify-between gap-3 border-b border-slate-100 px-6 py-4 dark:border-slate-800">
                            <div>
                                <h2 className="text-base font-semibold text-slate-900 dark:text-white">
                                    Category Mappings
                                </h2>
                                <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
                                    Explicit posting-account mappings for default expenses, income, clearing, and
                                    retained earnings.
                                </p>
                            </div>
                            {canManage && (
                                <button
                                    type="button"
                                    disabled={savingMappings}
                                    onClick={handleSaveMappings}
                                    className="flex h-9 items-center gap-2 rounded-xl bg-[#2a9d8f] px-4 text-xs font-semibold text-white transition-colors hover:bg-[#23867a] disabled:opacity-60"
                                >
                                    {savingMappings ? (
                                        <RefreshCw className="h-3.5 w-3.5 animate-spin" />
                                    ) : (
                                        <Check className="h-3.5 w-3.5" />
                                    )}
                                    Save Mappings
                                </button>
                            )}
                        </div>

                        <div className="divide-y divide-slate-100 dark:divide-slate-800">
                            {categoryMappings.length === 0 ? (
                                <div className="px-6 py-10 text-center text-xs text-slate-400">
                                    No category mappings configured yet. Apply a Chart of Accounts preset to seed
                                    default mappings.
                                </div>
                            ) : (
                                categoryMappings.map((mapping) => (
                                    <div
                                        key={mapping.mapping_key}
                                        className="flex flex-col gap-3 px-6 py-4 sm:flex-row sm:items-center sm:justify-between"
                                    >
                                        <div className="min-w-0 flex-1">
                                            <div className="flex items-center gap-2">
                                                <span className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                                                    {mapping.label}
                                                </span>
                                                <code className="rounded bg-slate-100 px-1.5 py-0.5 font-mono text-[11px] text-slate-600 dark:bg-slate-800 dark:text-slate-300">
                                                    {mapping.mapping_key}
                                                </code>
                                            </div>
                                            {mapping.description && (
                                                <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
                                                    {mapping.description}
                                                </p>
                                            )}
                                        </div>
                                        <div className="w-full sm:w-72">
                                            <Combobox
                                                options={accountOptions}
                                                value={mappingDrafts[mapping.mapping_key] ?? ''}
                                                ariaLabel={`Posting account for ${mapping.label}`}
                                                onChange={(val) =>
                                                    setMappingDrafts((prev) => ({
                                                        ...prev,
                                                        [mapping.mapping_key]: val,
                                                    }))
                                                }
                                                disabled={!canManage}
                                                placeholder="Select posting account..."
                                                searchPlaceholder="Search account code or name..."
                                            />
                                        </div>
                                    </div>
                                ))
                            )}
                        </div>
                    </section>
                )}

                {activeTab === 'webhooks' && (
                    <section className="rounded-2xl border border-slate-200 bg-white shadow-2xs dark:border-slate-800 dark:bg-slate-900">
                        <div className="flex flex-wrap items-center justify-between gap-3 border-b border-slate-100 px-6 py-4 dark:border-slate-800">
                            <div>
                                <h2 className="text-base font-semibold text-slate-900 dark:text-white">
                                    Outbound Webhooks
                                </h2>
                                <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
                                    Receive signed HTTP notifications when journals, reconciliations, or periods change.
                                </p>
                            </div>
                            {canManage && (
                                <button
                                    type="button"
                                    onClick={() => {
                                        setWebhookFormError(null);
                                        setWebhookModalOpen(true);
                                    }}
                                    className="flex h-9 items-center gap-2 rounded-xl bg-[#2a9d8f] px-3.5 text-xs font-semibold text-white transition-colors hover:bg-[#23867a]"
                                >
                                    <Plus className="h-4 w-4" />
                                    Add Endpoint
                                </button>
                            )}
                        </div>

                        {newlyCreatedWebhookSecret && (
                            <div
                                role="status"
                                className="mx-6 mt-4 rounded-xl border border-amber-300 bg-amber-50 p-4 dark:border-amber-700/70 dark:bg-amber-950/40"
                            >
                                <div className="flex flex-wrap items-start justify-between gap-3">
                                    <div className="min-w-0">
                                        <p className="text-xs font-bold text-amber-900 dark:text-amber-200">
                                            Copy your new webhook signing secret now
                                        </p>
                                        <p className="mt-0.5 text-xs break-words text-amber-800 dark:text-amber-300/90">
                                            For <span className="font-mono">{newlyCreatedWebhookSecret.url}</span>. It
                                            is shown once and cannot be revealed later.
                                        </p>
                                    </div>
                                    <button
                                        type="button"
                                        onClick={() => setNewlyCreatedWebhookSecret(null)}
                                        className="ml-auto text-xs font-semibold text-amber-800 underline hover:text-amber-950 dark:text-amber-300"
                                    >
                                        Dismiss
                                    </button>
                                </div>
                                <div className="mt-3 flex flex-col gap-2 sm:flex-row sm:items-center">
                                    <code className="min-w-0 flex-1 rounded-lg border border-amber-200 bg-white px-3 py-2 font-mono text-xs break-all text-slate-900 dark:border-amber-800/60 dark:bg-slate-950 dark:text-slate-100">
                                        {newlyCreatedWebhookSecret.secret}
                                    </code>
                                    <button
                                        type="button"
                                        onClick={() =>
                                            void handleCopyText(
                                                'new-webhook-secret',
                                                newlyCreatedWebhookSecret.secret,
                                                'Webhook signing secret',
                                            )
                                        }
                                        className="inline-flex h-9 shrink-0 items-center justify-center gap-1.5 rounded-lg bg-amber-700 px-3 text-xs font-semibold text-white hover:bg-amber-800 dark:bg-amber-600 dark:hover:bg-amber-500"
                                    >
                                        {copiedId === 'new-webhook-secret' ? (
                                            <Check className="h-3.5 w-3.5" />
                                        ) : (
                                            <Copy className="h-3.5 w-3.5" />
                                        )}
                                        {copiedId === 'new-webhook-secret' ? 'Copied' : 'Copy secret'}
                                    </button>
                                </div>
                            </div>
                        )}

                        {webhookList.length === 0 ? (
                            <div className="px-6 py-10 text-center text-xs text-slate-400">
                                No webhook endpoints configured for this workspace.
                            </div>
                        ) : (
                            <div className="divide-y divide-slate-100 dark:divide-slate-800">
                                {webhookList.map((hook) => {
                                    const secretPreview = webhookSecretPreview(hook);
                                    return (
                                        <div key={hook.id} className="space-y-2.5 px-6 py-4">
                                            <div className="flex flex-wrap items-center justify-between gap-2">
                                                <div className="flex min-w-0 items-center gap-2">
                                                    <span
                                                        className={`h-2.5 w-2.5 shrink-0 rounded-full ${
                                                            hook.is_active
                                                                ? 'bg-emerald-500'
                                                                : 'bg-slate-300 dark:bg-slate-600'
                                                        }`}
                                                    />
                                                    <code className="truncate font-mono text-xs font-semibold text-slate-900 dark:text-slate-100">
                                                        {hook.url}
                                                    </code>
                                                    <span
                                                        className={`rounded-full px-2 py-0.5 text-[10px] font-semibold ${
                                                            hook.is_active
                                                                ? 'bg-emerald-50 text-emerald-700 dark:bg-emerald-950/60 dark:text-emerald-300'
                                                                : 'bg-slate-100 text-slate-500 dark:bg-slate-800 dark:text-slate-400'
                                                        }`}
                                                    >
                                                        {hook.is_active ? 'Active' : 'Paused'}
                                                    </span>
                                                </div>
                                                {canManage && (
                                                    <div className="flex w-full items-center justify-end gap-2 sm:w-auto">
                                                        <button
                                                            type="button"
                                                            onClick={() => handleToggleDeliveries(hook.id)}
                                                            className="inline-flex items-center gap-1 rounded-lg border border-slate-200 px-2.5 py-1 text-xs font-medium text-slate-700 hover:bg-slate-50 dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-800"
                                                        >
                                                            <History className="h-3.5 w-3.5" />
                                                            Deliveries
                                                            {expandedWebhookId === hook.id ? (
                                                                <ChevronUp className="h-3 w-3" />
                                                            ) : (
                                                                <ChevronDown className="h-3 w-3" />
                                                            )}
                                                        </button>
                                                        <button
                                                            type="button"
                                                            onClick={() => void handleToggleWebhook(hook)}
                                                            disabled={webhookBusyId !== null}
                                                            className="rounded-lg border border-slate-200 px-2.5 py-1 text-xs font-medium text-slate-700 hover:bg-slate-50 disabled:cursor-not-allowed disabled:opacity-60 dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-800"
                                                        >
                                                            {webhookBusyId === hook.id
                                                                ? 'Updating…'
                                                                : hook.is_active
                                                                  ? 'Pause'
                                                                  : 'Resume'}
                                                        </button>
                                                        <button
                                                            type="button"
                                                            onClick={() => setWebhookToDelete(hook)}
                                                            disabled={webhookBusyId !== null}
                                                            aria-label={`Delete webhook ${hook.url}`}
                                                            className="flex h-7 w-7 items-center justify-center rounded-lg text-slate-400 hover:bg-red-50 hover:text-red-600 disabled:cursor-not-allowed disabled:opacity-50 dark:hover:bg-red-950/40"
                                                        >
                                                            <Trash2 className="h-3.5 w-3.5" />
                                                        </button>
                                                    </div>
                                                )}
                                            </div>

                                            <div className="flex flex-wrap gap-1.5">
                                                {hook.events.map((ev) => (
                                                    <span
                                                        key={ev}
                                                        className="rounded-md bg-slate-100 px-2 py-0.5 font-mono text-[11px] text-slate-600 dark:bg-slate-800 dark:text-slate-300"
                                                    >
                                                        {ev}
                                                    </span>
                                                ))}
                                            </div>

                                            {secretPreview && (
                                                <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-slate-500 dark:text-slate-400">
                                                    <KeyRound className="h-3.5 w-3.5" />
                                                    <span>
                                                        Signing secret{' '}
                                                        <span className="font-mono">{secretPreview}</span>
                                                    </span>
                                                    <span className="text-[11px] text-slate-400 dark:text-slate-500">
                                                        shown only at creation
                                                    </span>
                                                </div>
                                            )}

                                            {canManage && expandedWebhookId === hook.id && (
                                                <div className="mt-2 rounded-lg border border-slate-200 bg-slate-50/70 dark:border-slate-800 dark:bg-slate-950/50">
                                                    <div className="flex flex-wrap items-center justify-between gap-x-2 gap-y-1 border-b border-slate-200 px-3.5 py-2 dark:border-slate-800">
                                                        <span className="text-[11px] font-semibold tracking-wide text-slate-600 uppercase dark:text-slate-400">
                                                            Recent Deliveries (last 100)
                                                        </span>
                                                        <button
                                                            type="button"
                                                            disabled={loadingDeliveriesId === hook.id}
                                                            onClick={() => void loadWebhookDeliveries(hook.id)}
                                                            className="inline-flex items-center gap-1 rounded-md px-2 py-1 text-[11px] font-medium text-slate-600 hover:bg-slate-200/70 disabled:opacity-50 dark:text-slate-300 dark:hover:bg-slate-800"
                                                        >
                                                            <RefreshCw
                                                                className={`h-3 w-3 ${loadingDeliveriesId === hook.id ? 'animate-spin' : ''}`}
                                                            />
                                                            Refresh
                                                        </button>
                                                    </div>

                                                    {loadingDeliveriesId === hook.id && !deliveriesByHook[hook.id] ? (
                                                        <div className="px-4 py-6 text-center text-xs text-slate-400">
                                                            Loading delivery history…
                                                        </div>
                                                    ) : (deliveriesByHook[hook.id] ?? []).length === 0 ? (
                                                        <div className="px-4 py-6 text-center text-xs text-slate-400">
                                                            No deliveries recorded for this endpoint yet.
                                                        </div>
                                                    ) : (
                                                        <div className="divide-y divide-slate-200/80 dark:divide-slate-800">
                                                            {(deliveriesByHook[hook.id] ?? []).map((d) => {
                                                                const statusStyle =
                                                                    d.status === 'delivered'
                                                                        ? 'bg-emerald-50 text-emerald-700 dark:bg-emerald-950/60 dark:text-emerald-300'
                                                                        : d.status === 'failed'
                                                                          ? 'bg-red-50 text-red-700 dark:bg-red-950/60 dark:text-red-300'
                                                                          : 'bg-amber-50 text-amber-700 dark:bg-amber-950/60 dark:text-amber-300';
                                                                return (
                                                                    <div
                                                                        key={d.id}
                                                                        className="flex flex-wrap items-center justify-between gap-2 px-3.5 py-2.5 text-xs"
                                                                    >
                                                                        <div className="min-w-0 space-y-0.5">
                                                                            <div className="flex flex-wrap items-center gap-2">
                                                                                <code className="font-mono font-semibold text-slate-900 dark:text-slate-100">
                                                                                    {d.event_name}
                                                                                </code>
                                                                                <span
                                                                                    className={`rounded-full px-2 py-0.5 text-[10px] font-semibold capitalize ${statusStyle}`}
                                                                                >
                                                                                    {d.status}
                                                                                </span>
                                                                                {d.last_http_status != null && (
                                                                                    <span className="font-mono text-[11px] text-slate-500 dark:text-slate-400">
                                                                                        HTTP {d.last_http_status}
                                                                                    </span>
                                                                                )}
                                                                                <span className="text-[11px] text-slate-500 dark:text-slate-400">
                                                                                    · {d.attempt_count}{' '}
                                                                                    {d.attempt_count === 1
                                                                                        ? 'attempt'
                                                                                        : 'attempts'}
                                                                                </span>
                                                                                <span className="font-mono text-[11px] text-slate-400">
                                                                                    ·{' '}
                                                                                    {(d.delivered_at ?? d.created_at)
                                                                                        .slice(0, 19)
                                                                                        .replace('T', ' ')}
                                                                                </span>
                                                                            </div>
                                                                            {d.last_error && (
                                                                                <p className="font-mono text-[11px] break-words text-red-600 dark:text-red-400">
                                                                                    {d.last_error}
                                                                                </p>
                                                                            )}
                                                                        </div>
                                                                        <button
                                                                            type="button"
                                                                            disabled={
                                                                                replayingDeliveryId === d.id ||
                                                                                !hook.is_active ||
                                                                                d.status === 'pending'
                                                                            }
                                                                            title={
                                                                                !hook.is_active
                                                                                    ? 'Resume endpoint before replaying deliveries'
                                                                                    : d.status === 'pending'
                                                                                      ? 'Delivery is already queued'
                                                                                      : 'Replay webhook delivery'
                                                                            }
                                                                            onClick={() =>
                                                                                void handleReplayDelivery(hook, d)
                                                                            }
                                                                            className="inline-flex shrink-0 items-center gap-1 rounded-md border border-slate-200 bg-white px-2.5 py-1 text-[11px] font-semibold text-slate-700 hover:bg-slate-100 disabled:cursor-not-allowed disabled:opacity-50 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200 dark:hover:bg-slate-800"
                                                                        >
                                                                            <RotateCcw className="h-3 w-3" />
                                                                            {replayingDeliveryId === d.id
                                                                                ? 'Replaying…'
                                                                                : 'Replay'}
                                                                        </button>
                                                                    </div>
                                                                );
                                                            })}
                                                        </div>
                                                    )}
                                                </div>
                                            )}
                                        </div>
                                    );
                                })}
                            </div>
                        )}
                    </section>
                )}

                {activeTab === 'ai' && canManage && slug && <AiSettingsTab slug={slug} />}

                {activeTab === 'tokens' && canManage && (
                    <section className="space-y-4">
                        {newlyCreatedToken && (
                            <div
                                role="status"
                                className="rounded-xl border border-amber-300 bg-amber-50 p-4 dark:border-amber-700/70 dark:bg-amber-950/40"
                            >
                                <div className="flex flex-wrap items-start justify-between gap-3">
                                    <div>
                                        <p className="text-xs font-bold text-amber-900 dark:text-amber-200">
                                            Copy your new API token for &ldquo;{newlyCreatedToken.name}&rdquo; now
                                        </p>
                                        <p className="mt-0.5 text-xs text-amber-800 dark:text-amber-300/90">
                                            For security, tokens are stored SHA-256 hashed and will never be displayed
                                            again.
                                        </p>
                                    </div>
                                    <button
                                        type="button"
                                        onClick={() => setNewlyCreatedToken(null)}
                                        className="text-xs font-semibold text-amber-800 underline hover:text-amber-950 dark:text-amber-300"
                                    >
                                        Dismiss
                                    </button>
                                </div>
                                <div className="mt-3 flex flex-wrap items-center gap-2">
                                    <code className="flex-1 rounded-lg border border-amber-200 bg-white px-3 py-2 font-mono text-xs break-all text-slate-900 dark:border-amber-800/60 dark:bg-slate-950 dark:text-slate-100">
                                        {newlyCreatedToken.plaintext}
                                    </code>
                                    <button
                                        type="button"
                                        onClick={() =>
                                            void handleCopyText(
                                                'new-api-token',
                                                newlyCreatedToken.plaintext,
                                                'API token',
                                            )
                                        }
                                        className="inline-flex h-9 items-center gap-1.5 rounded-lg bg-[#2a9d8f] px-3.5 text-xs font-semibold text-white hover:bg-[#23867a]"
                                    >
                                        {copiedId === 'new-api-token' ? (
                                            <Check className="h-3.5 w-3.5" />
                                        ) : (
                                            <Copy className="h-3.5 w-3.5" />
                                        )}
                                        {copiedId === 'new-api-token' ? 'Copied' : 'Copy Token'}
                                    </button>
                                </div>
                            </div>
                        )}

                        <div className="overflow-hidden rounded-xl border border-slate-200 bg-white shadow-xs dark:border-slate-800 dark:bg-slate-900">
                            <div className="flex flex-wrap items-center justify-between gap-3 border-b border-slate-100 px-6 py-4 dark:border-slate-800">
                                <div>
                                    <h2 className="text-sm font-semibold text-slate-900 dark:text-white">
                                        Workspace API Tokens
                                    </h2>
                                    <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
                                        Bearer tokens for <code className="font-mono">buwiz-forms</code> (scoped to{' '}
                                        <code className="font-mono">tax:read</code>). Owner &amp; Admin only.
                                    </p>
                                </div>
                                <button
                                    type="button"
                                    onClick={() => setTokenModalOpen(true)}
                                    className="inline-flex h-9 items-center gap-1.5 rounded-lg bg-[#2a9d8f] px-3.5 text-xs font-semibold text-white shadow-xs hover:bg-[#23867a]"
                                >
                                    <Plus className="h-3.5 w-3.5" />
                                    New API Token
                                </button>
                            </div>

                            {tokenList.length === 0 ? (
                                <div className="px-6 py-10 text-center text-xs text-slate-400">
                                    No workspace API tokens created yet. Create a{' '}
                                    <code className="font-mono">tax:read</code> token to connect{' '}
                                    <code className="font-mono">buwiz-forms</code>.
                                </div>
                            ) : (
                                <div className="divide-y divide-slate-100 dark:divide-slate-800">
                                    {tokenList.map((tok) => {
                                        const isRevoked = Boolean(tok.revoked_at);
                                        return (
                                            <div
                                                key={tok.id}
                                                className="flex flex-wrap items-center justify-between gap-3 px-6 py-4"
                                            >
                                                <div className="space-y-1">
                                                    <div className="flex flex-wrap items-center gap-2">
                                                        <span className="text-sm font-semibold text-slate-900 dark:text-white">
                                                            {tok.name}
                                                        </span>
                                                        <code className="rounded bg-slate-100 px-2 py-0.5 font-mono text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-300">
                                                            bks_••••{tok.token_last4}
                                                        </code>
                                                        <span
                                                            className={`rounded-full px-2 py-0.5 text-[10px] font-semibold ${
                                                                isRevoked
                                                                    ? 'bg-red-50 text-red-700 dark:bg-red-950/60 dark:text-red-300'
                                                                    : 'bg-emerald-50 text-emerald-700 dark:bg-emerald-950/60 dark:text-emerald-300'
                                                            }`}
                                                        >
                                                            {isRevoked ? 'Revoked' : 'Active'}
                                                        </span>
                                                    </div>
                                                    <div className="flex flex-wrap items-center gap-2 text-xs text-slate-500 dark:text-slate-400">
                                                        {tok.scopes.map((scope) => (
                                                            <span
                                                                key={scope}
                                                                className="rounded-md bg-teal-50 px-1.5 py-0.5 font-mono text-[11px] font-medium text-teal-700 dark:bg-teal-950/60 dark:text-teal-300"
                                                            >
                                                                {scope}
                                                            </span>
                                                        ))}
                                                        <span>· Created {tok.created_at.slice(0, 10)}</span>
                                                        {tok.last_used_at && (
                                                            <span>· Last used {tok.last_used_at.slice(0, 10)}</span>
                                                        )}
                                                    </div>
                                                </div>
                                                {!isRevoked && (
                                                    <button
                                                        type="button"
                                                        onClick={() => setTokenToRevoke(tok)}
                                                        className="rounded-lg border border-red-200 px-3 py-1.5 text-xs font-semibold text-red-700 hover:bg-red-50 dark:border-red-900/60 dark:text-red-400 dark:hover:bg-red-950/40"
                                                    >
                                                        Revoke
                                                    </button>
                                                )}
                                            </div>
                                        );
                                    })}
                                </div>
                            )}
                        </div>
                    </section>
                )}
            </div>

            <Modal
                open={inviteModalOpen}
                onClose={() => setInviteModalOpen(false)}
                title="Invite Team Member"
                description={`Send an email invitation to join ${workspace?.name ?? 'this workspace'}.`}
                size="sm"
                mobile="sheet"
                footer={
                    <>
                        <button
                            type="button"
                            onClick={() => setInviteModalOpen(false)}
                            className="h-10 rounded-lg border border-slate-200 px-4 text-sm font-medium text-slate-700 hover:bg-slate-50 dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-800"
                        >
                            Cancel
                        </button>
                        <button
                            type="button"
                            disabled={inviteForm.processing || !inviteForm.data.email.trim()}
                            onClick={handleInviteSubmit}
                            className="h-10 rounded-lg bg-[#2a9d8f] px-4 text-sm font-semibold text-white hover:bg-[#23867a] disabled:opacity-60"
                        >
                            {inviteForm.processing ? 'Sending...' : 'Send Invite'}
                        </button>
                    </>
                }
            >
                <form onSubmit={handleInviteSubmit} className="space-y-4">
                    <div>
                        <label
                            htmlFor="invite-email"
                            className="mb-1.5 block text-xs font-semibold text-slate-700 dark:text-slate-300"
                        >
                            Email address
                        </label>
                        <input
                            id="invite-email"
                            type="email"
                            required
                            data-autofocus
                            value={inviteForm.data.email}
                            onChange={(e) => inviteForm.setData('email', e.target.value)}
                            placeholder="accountant@company.com"
                            className="w-full rounded-lg border border-slate-200 bg-white px-3 py-2 text-sm text-slate-900 focus:border-[#2a9d8f] focus:ring-2 focus:ring-[#2a9d8f]/15 focus:outline-none dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
                        />
                        {inviteForm.errors.email && (
                            <p className="mt-1 text-xs text-red-600">{inviteForm.errors.email}</p>
                        )}
                    </div>

                    <div>
                        <label className="mb-1.5 block text-xs font-semibold text-slate-700 dark:text-slate-300">
                            Workspace Role
                        </label>
                        <Combobox
                            options={roleSelectOptions}
                            value={inviteForm.data.role}
                            ariaLabel="Workspace role for invitation"
                            onChange={(val) => inviteForm.setData('role', val as WorkspaceRole)}
                        />
                        <p className="mt-1.5 text-xs text-slate-500 dark:text-slate-400">
                            {WORKSPACE_ROLE_META[inviteForm.data.role].description}
                        </p>
                    </div>
                </form>
            </Modal>

            <Modal
                open={webhookModalOpen}
                onClose={() => {
                    setWebhookFormError(null);
                    setWebhookModalOpen(false);
                }}
                title="Add Webhook Endpoint"
                description="Books signs every delivery with HMAC-SHA256. The signing secret is shown once after creation."
                size="md"
                mobile="sheet"
                footer={
                    <>
                        <button
                            type="button"
                            onClick={() => {
                                setWebhookFormError(null);
                                setWebhookModalOpen(false);
                            }}
                            className="h-10 rounded-lg border border-slate-200 px-4 text-sm font-medium text-slate-700 hover:bg-slate-50 dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-800"
                        >
                            Cancel
                        </button>
                        <button
                            type="button"
                            disabled={webhookSubmitting || !webhookUrl.trim() || webhookEvents.length === 0}
                            onClick={(e) => void handleCreateWebhook(e)}
                            className="h-10 rounded-lg bg-[#2a9d8f] px-4 text-sm font-semibold text-white hover:bg-[#23867a] disabled:opacity-60"
                        >
                            {webhookSubmitting ? 'Creating…' : 'Create Webhook'}
                        </button>
                    </>
                }
            >
                <form onSubmit={(e) => void handleCreateWebhook(e)} className="space-y-4">
                    <div>
                        <label
                            htmlFor="webhook-url"
                            className="mb-1.5 block text-xs font-semibold text-slate-700 dark:text-slate-300"
                        >
                            Endpoint URL (HTTPS)
                        </label>
                        <input
                            id="webhook-url"
                            type="url"
                            required
                            data-autofocus
                            value={webhookUrl}
                            onChange={(e) => {
                                setWebhookUrl(e.target.value);
                                setWebhookFormError(null);
                            }}
                            aria-invalid={Boolean(webhookFormError)}
                            aria-describedby={webhookFormError ? 'webhook-create-error' : undefined}
                            placeholder="https://api.example.com/webhooks/books"
                            className="w-full rounded-lg border border-slate-200 bg-white px-3 py-2 font-mono text-sm text-slate-900 focus:border-[#2a9d8f] focus:ring-2 focus:ring-[#2a9d8f]/15 focus:outline-none dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
                        />
                        {webhookFormError && (
                            <p id="webhook-create-error" role="alert" className="mt-1 text-xs text-red-600">
                                {webhookFormError}
                            </p>
                        )}
                    </div>

                    <div>
                        <label className="mb-1.5 block text-xs font-semibold text-slate-700 dark:text-slate-300">
                            Subscribed Events
                        </label>
                        <MultiCheckboxCombobox
                            options={webhookEventOptions}
                            values={webhookEvents}
                            ariaLabel="Subscribed webhook events"
                            onChange={(vals) => {
                                setWebhookEvents(vals);
                                setWebhookFormError(null);
                            }}
                            placeholder="Select events..."
                        />
                    </div>
                </form>
            </Modal>

            <ConfirmModal
                open={Boolean(memberToRemove)}
                title="Remove team member?"
                subtitle="Access to this workspace will be revoked immediately"
                message={
                    memberToRemove ? (
                        <p>
                            Remove <strong>{memberToRemove.name}</strong> ({memberToRemove.email}) from{' '}
                            <strong>{workspace?.name}</strong>? Their historical audit trail remains intact.
                        </p>
                    ) : null
                }
                confirmLabel="Remove Member"
                onConfirm={handleRemoveMember}
                onCancel={() => setMemberToRemove(null)}
            />

            <ConfirmModal
                open={Boolean(inviteToRevoke)}
                title="Revoke invitation?"
                subtitle="The invitation link will stop working"
                message={
                    inviteToRevoke ? (
                        <p>
                            Revoke the pending invitation for <strong>{inviteToRevoke.email}</strong>?
                        </p>
                    ) : null
                }
                confirmLabel="Revoke Invitation"
                onConfirm={handleRevokeInvite}
                onCancel={() => setInviteToRevoke(null)}
            />

            <ConfirmModal
                open={Boolean(webhookToDelete)}
                title="Delete webhook endpoint?"
                subtitle="Future deliveries will stop, but history remains auditable"
                message={
                    webhookToDelete ? (
                        <p>
                            Delete webhook <code className="font-mono text-xs break-all">{webhookToDelete.url}</code>?
                            The endpoint will be paused and hidden from this list. Existing delivery history is
                            preserved for audit.
                        </p>
                    ) : null
                }
                confirmLabel="Delete Webhook"
                isLoading={Boolean(webhookToDelete && webhookBusyId === webhookToDelete.id)}
                onConfirm={() => void handleDeleteWebhook()}
                onCancel={() => setWebhookToDelete(null)}
            />

            <Modal
                open={tokenModalOpen}
                onClose={() => setTokenModalOpen(false)}
                title="Create Workspace API Token"
                description="Generate a workspace-scoped Bearer token for buwiz-forms tax export."
                size="sm"
                mobile="sheet"
                footer={
                    <>
                        <button
                            type="button"
                            onClick={() => setTokenModalOpen(false)}
                            className="h-10 rounded-lg border border-slate-200 px-4 text-sm font-medium text-slate-700 hover:bg-slate-50 dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-800"
                        >
                            Cancel
                        </button>
                        <button
                            type="button"
                            disabled={tokenBusy || !tokenName.trim()}
                            onClick={(e) => void handleCreateApiToken(e)}
                            className="h-10 rounded-lg bg-[#2a9d8f] px-4 text-sm font-semibold text-white hover:bg-[#23867a] disabled:opacity-60"
                        >
                            {tokenBusy ? 'Creating…' : 'Generate Token'}
                        </button>
                    </>
                }
            >
                <form onSubmit={(e) => void handleCreateApiToken(e)} className="space-y-4">
                    <div>
                        <label
                            htmlFor="api-token-name"
                            className="mb-1.5 block text-xs font-semibold text-slate-700 dark:text-slate-300"
                        >
                            Token Name *
                        </label>
                        <input
                            id="api-token-name"
                            type="text"
                            required
                            data-autofocus
                            value={tokenName}
                            onChange={(e) => setTokenName(e.target.value)}
                            placeholder="e.g. buwiz-forms Desktop (Finance)"
                            className="w-full rounded-lg border border-slate-200 bg-white px-3 py-2 text-sm text-slate-900 focus:border-[#2a9d8f] focus:ring-2 focus:ring-[#2a9d8f]/15 focus:outline-none dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
                        />
                    </div>
                    <div className="rounded-lg border border-slate-200 bg-slate-50 p-3 text-xs text-slate-600 dark:border-slate-800 dark:bg-slate-950/60 dark:text-slate-300">
                        <div className="font-semibold text-slate-800 dark:text-slate-200">Granted Scope</div>
                        <div className="mt-1 flex items-center gap-2">
                            <code className="rounded bg-teal-100 px-2 py-0.5 font-mono text-[11px] font-semibold text-teal-800 dark:bg-teal-950 dark:text-teal-300">
                                tax:read
                            </code>
                            <span>Read-only access to GET /api/v1/workspaces/{slug}/tax-summary</span>
                        </div>
                    </div>
                </form>
            </Modal>

            <ConfirmModal
                open={Boolean(tokenToRevoke)}
                title="Revoke API token?"
                subtitle="Any client using this Bearer token will immediately receive 401 Unauthorized"
                message={
                    tokenToRevoke ? (
                        <p>
                            Revoke <strong>{tokenToRevoke.name}</strong> (
                            <code className="font-mono text-xs">bks_••••{tokenToRevoke.token_last4}</code>)? This cannot
                            be undone.
                        </p>
                    ) : null
                }
                confirmLabel={tokenBusy ? 'Revoking…' : 'Revoke Token'}
                onConfirm={() => void handleRevokeApiToken()}
                onCancel={() => setTokenToRevoke(null)}
            />
        </AppLayout>
    );
}
