import { useCallback, useEffect, useMemo, useState } from 'react';
import type { FormEvent, ReactNode } from 'react';
import { BadgeCheck, ChevronDown, ChevronUp, Pencil, Plug, Plus, RefreshCw, Sparkles, Trash2, X } from 'lucide-react';
import { ConfirmModal } from '@/components/shared/ConfirmModal';
import { Modal } from '@/components/ui/Modal';
import { useToast } from '@/components/ui/Toast';
import { getCsrfHeaders } from '@/lib/csrf';
import { workspacePath } from '@/types/books';
import {
    AI_CAPABILITY_META,
    AI_ERROR_MESSAGES,
    AI_PROVIDER_LABELS,
    type AiCapability,
    type AiConnectionItem,
    type AiConnectionTestResult,
    type AiDiscoveredModel,
    type AiModelItem,
    type AiProviderKind,
    type AiSettingsPayload,
} from '@/types/ai';

const INPUT =
    'w-full rounded-lg border border-slate-200 bg-white px-3 py-2 text-sm text-slate-900 focus:border-[#2a9d8f] focus:ring-2 focus:ring-[#2a9d8f]/15 focus:outline-none disabled:opacity-60 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100';
const PRIMARY =
    'inline-flex h-9 items-center gap-1.5 rounded-xl bg-[#2a9d8f] px-3.5 text-xs font-semibold text-white transition-colors hover:bg-[#23867a] disabled:opacity-60';
const SECONDARY =
    'inline-flex h-8 items-center gap-1.5 rounded-lg border border-slate-200 px-2.5 text-xs font-semibold text-slate-700 hover:bg-slate-50 disabled:opacity-60 dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-800';
const ICON_BUTTON =
    'inline-flex h-8 w-8 items-center justify-center rounded-lg text-slate-500 hover:bg-slate-100 hover:text-slate-800 disabled:opacity-40 dark:hover:bg-slate-800 dark:hover:text-slate-100';

const STATUS_STYLE: Record<AiConnectionItem['status'], { label: string; className: string }> = {
    untested: { label: 'Not tested', className: 'bg-slate-100 text-slate-600 dark:bg-slate-800 dark:text-slate-300' },
    ok: {
        label: 'Connected',
        className: 'bg-emerald-50 text-emerald-700 dark:bg-emerald-950/50 dark:text-emerald-300',
    },
    invalid: { label: 'Bad key', className: 'bg-rose-50 text-rose-700 dark:bg-rose-950/50 dark:text-rose-300' },
    unreachable: {
        label: 'Unreachable',
        className: 'bg-amber-50 text-amber-700 dark:bg-amber-950/50 dark:text-amber-300',
    },
};

class AiRequestError extends Error {}

async function aiRequest<T>(method: string, url: string, body?: unknown): Promise<T> {
    const res = await fetch(url, {
        method,
        credentials: 'same-origin',
        headers: {
            Accept: 'application/json',
            ...(body === undefined ? {} : { 'Content-Type': 'application/json' }),
            ...getCsrfHeaders(),
        },
        body: body === undefined ? undefined : JSON.stringify(body),
    });
    const data = (await res.json().catch(() => null)) as (T & { message?: string }) | null;
    if (!res.ok || data === null) {
        throw new AiRequestError(data?.message ?? `Request failed (${res.status})`);
    }
    return data;
}

function errorText(error: unknown): string {
    return error instanceof Error ? error.message : 'Something went wrong';
}

function Card({
    title,
    description,
    action,
    children,
}: {
    title: string;
    description: ReactNode;
    action?: ReactNode;
    children: ReactNode;
}) {
    return (
        <div className="overflow-hidden rounded-xl border border-slate-200 bg-white shadow-xs dark:border-slate-800 dark:bg-slate-900">
            <div className="flex flex-wrap items-center justify-between gap-3 border-b border-slate-100 px-6 py-4 dark:border-slate-800">
                <div>
                    <h2 className="text-sm font-semibold text-slate-900 dark:text-white">{title}</h2>
                    <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">{description}</p>
                </div>
                {action}
            </div>
            {children}
        </div>
    );
}

function Field({ label, hint, children }: { label: string; hint?: string; children: ReactNode }) {
    return (
        <label className="block space-y-1.5">
            <span className="text-xs font-semibold text-slate-700 dark:text-slate-200">{label}</span>
            {children}
            {hint && <span className="block text-[11px] text-slate-500 dark:text-slate-400">{hint}</span>}
        </label>
    );
}

function CapabilityChip({ capability, verified }: { capability: AiCapability; verified: boolean }) {
    return (
        <span
            className={`inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[11px] font-semibold ${
                verified
                    ? 'bg-emerald-50 text-emerald-700 dark:bg-emerald-950/50 dark:text-emerald-300'
                    : 'bg-slate-100 text-slate-600 dark:bg-slate-800 dark:text-slate-300'
            }`}
            title={verified ? 'Verified by a check call' : 'Declared, not verified'}
        >
            {verified && <BadgeCheck className="h-3 w-3" />}
            {AI_CAPABILITY_META[capability].label}
        </span>
    );
}

interface ConnectionForm {
    kind: AiProviderKind;
    label: string;
    base_url: string;
    api_key: string;
    supports_json_schema: boolean;
}

const EMPTY_CONNECTION: ConnectionForm = {
    kind: 'openai',
    label: '',
    base_url: '',
    api_key: '',
    supports_json_schema: true,
};

interface ModelForm {
    id: string | null;
    connection_id: string;
    model_id: string;
    display_name: string;
    capabilities: AiCapability[];
    enabled: boolean;
    input_price_per_mtok: string;
    output_price_per_mtok: string;
    image_price: string;
}

function modelFormFrom(model: AiModelItem): ModelForm {
    return {
        id: model.id,
        connection_id: model.connection_id,
        model_id: model.model_id,
        display_name: model.display_name ?? '',
        capabilities: model.capabilities,
        enabled: model.enabled,
        input_price_per_mtok: model.input_price_per_mtok ?? '',
        output_price_per_mtok: model.output_price_per_mtok ?? '',
        image_price: model.image_price ?? '',
    };
}

export function AiSettingsTab({ slug }: { slug: string }) {
    const { showToast } = useToast();
    const [settings, setSettings] = useState<AiSettingsPayload | null>(null);
    const [loadError, setLoadError] = useState<string | null>(null);
    const [busy, setBusy] = useState<string | null>(null);
    const [connectionForm, setConnectionForm] = useState<ConnectionForm | null>(null);
    const [editingConnection, setEditingConnection] = useState<AiConnectionItem | null>(null);
    const [formError, setFormError] = useState<string | null>(null);
    const [connectionToDelete, setConnectionToDelete] = useState<AiConnectionItem | null>(null);
    const [discovery, setDiscovery] = useState<{ connection: AiConnectionItem; models: AiDiscoveredModel[] } | null>(
        null,
    );
    const [discoveryFilter, setDiscoveryFilter] = useState('');
    const [modelForm, setModelForm] = useState<ModelForm | null>(null);
    const [modelToDelete, setModelToDelete] = useState<AiModelItem | null>(null);
    const [budget, setBudget] = useState({ usd: '', cap: '' });

    const url = useCallback((path: string) => workspacePath(slug, `/ai${path}`), [slug]);

    const apply = useCallback((payload: AiSettingsPayload) => setSettings(payload), []);

    const applyWithBudget = useCallback((payload: AiSettingsPayload) => {
        setSettings(payload);
        setBudget({
            usd: payload.budget.monthly_budget_usd ?? '',
            cap: payload.budget.monthly_request_cap === null ? '' : String(payload.budget.monthly_request_cap),
        });
    }, []);

    useEffect(() => {
        let cancelled = false;
        aiRequest<AiSettingsPayload>('GET', url(''))
            .then((payload) => !cancelled && applyWithBudget(payload))
            .catch((error: unknown) => !cancelled && setLoadError(errorText(error)));
        return () => {
            cancelled = true;
        };
    }, [url, applyWithBudget]);

    const connectionsById = useMemo(
        () => new Map((settings?.connections ?? []).map((connection) => [connection.id, connection])),
        [settings],
    );
    const modelsById = useMemo(() => new Map((settings?.models ?? []).map((model) => [model.id, model])), [settings]);

    const run = async <T,>(key: string, action: () => Promise<T>): Promise<T | null> => {
        setBusy(key);
        try {
            return await action();
        } catch (error) {
            showToast(errorText(error), { icon: 'error' });
            return null;
        } finally {
            setBusy(null);
        }
    };

    const modelLabel = (model: AiModelItem) => {
        const connection = connectionsById.get(model.connection_id);
        return `${connection?.label ?? 'Unknown'} · ${model.display_name || model.model_id}`;
    };

    const submitConnection = async (event: FormEvent) => {
        event.preventDefault();
        if (!connectionForm) return;
        setFormError(null);
        setBusy('connection-form');
        try {
            if (editingConnection) {
                const payload = await aiRequest<AiSettingsPayload>(
                    'PATCH',
                    url(`/connections/${editingConnection.id}`),
                    {
                        label: connectionForm.label,
                        base_url: connectionForm.base_url,
                        api_key: connectionForm.api_key || undefined,
                        supports_json_schema: connectionForm.supports_json_schema,
                    },
                );
                apply(payload);
            } else {
                const payload = await aiRequest<AiSettingsPayload>('POST', url('/connections'), connectionForm);
                apply(payload);
            }
            setConnectionForm(null);
            setEditingConnection(null);
        } catch (error) {
            setFormError(errorText(error));
        } finally {
            setBusy(null);
        }
    };

    const testConnection = async (connection: AiConnectionItem) => {
        const result = await run(`test-${connection.id}`, () =>
            aiRequest<AiConnectionTestResult>('POST', url(`/connections/${connection.id}/test`)),
        );
        if (!result) return;
        const refreshed = await aiRequest<AiSettingsPayload>('GET', url('')).catch(() => null);
        if (refreshed) apply(refreshed);
        if (result.ok) {
            showToast(`Connected · ${result.models.length} models available`, { icon: 'success' });
            setDiscoveryFilter('');
            setDiscovery({ connection, models: result.models });
        } else {
            showToast(AI_ERROR_MESSAGES[result.error ?? 'provider'] ?? AI_ERROR_MESSAGES.provider, { icon: 'error' });
        }
    };

    const submitModel = async (event: FormEvent) => {
        event.preventDefault();
        if (!modelForm) return;
        setFormError(null);
        setBusy('model-form');
        const fields = {
            display_name: modelForm.display_name,
            capabilities: modelForm.capabilities,
            enabled: modelForm.enabled,
            input_price_per_mtok: modelForm.input_price_per_mtok,
            output_price_per_mtok: modelForm.output_price_per_mtok,
            image_price: modelForm.image_price,
        };
        try {
            const payload = modelForm.id
                ? await aiRequest<AiSettingsPayload>('PATCH', url(`/models/${modelForm.id}`), fields)
                : await aiRequest<AiSettingsPayload>('POST', url('/models'), {
                      ...fields,
                      connection_id: modelForm.connection_id,
                      model_id: modelForm.model_id,
                  });
            apply(payload);
            setModelForm(null);
        } catch (error) {
            setFormError(errorText(error));
        } finally {
            setBusy(null);
        }
    };

    const toggleModel = async (model: AiModelItem) => {
        const form = modelFormFrom(model);
        const payload = await run(`toggle-${model.id}`, () =>
            aiRequest<AiSettingsPayload>('PATCH', url(`/models/${model.id}`), { ...form, enabled: !model.enabled }),
        );
        if (payload) apply(payload);
    };

    const verify = async (model: AiModelItem, capability: AiCapability) => {
        const payload = await run(`verify-${model.id}-${capability}`, () =>
            aiRequest<AiSettingsPayload>('POST', url(`/models/${model.id}/verifications`), { capability }),
        );
        if (!payload) return;
        apply(payload);
        const label = AI_CAPABILITY_META[capability].label;
        if (payload.verification?.passed) {
            showToast(`${label} verified`, { icon: 'success' });
        } else {
            const reason = AI_ERROR_MESSAGES[payload.verification?.error ?? 'provider'] ?? AI_ERROR_MESSAGES.provider;
            showToast(`${label} check failed: ${reason}`, { icon: 'error' });
        }
    };

    const saveDefault = async (capability: AiCapability, modelIds: string[]) => {
        const payload = await run(`default-${capability}`, () =>
            aiRequest<AiSettingsPayload>('PUT', url(`/defaults/${capability}`), { model_ids: modelIds }),
        );
        if (payload) apply(payload);
    };

    const saveBudget = async (event: FormEvent) => {
        event.preventDefault();
        const cap = budget.cap.trim() === '' ? null : Number(budget.cap);
        if (cap !== null && (!Number.isInteger(cap) || cap < 0)) {
            showToast('Request cap must be a whole number', { icon: 'error' });
            return;
        }
        const payload = await run('budget', () =>
            aiRequest<AiSettingsPayload>('PATCH', url(''), {
                monthly_budget_usd: budget.usd.trim() || null,
                monthly_request_cap: cap,
            }),
        );
        if (payload) {
            applyWithBudget(payload);
            showToast('AI limits saved', { icon: 'success' });
        }
    };

    if (loadError) {
        return (
            <div className="rounded-xl border border-rose-200 bg-rose-50 p-4 text-sm text-rose-700 dark:border-rose-900 dark:bg-rose-950/40 dark:text-rose-300">
                Could not load AI settings: {loadError}
            </div>
        );
    }
    if (!settings) {
        return <div className="p-6 text-sm text-slate-500 dark:text-slate-400">Loading AI settings…</div>;
    }

    const kindOption = settings.provider_kinds.find((option) => option.kind === connectionForm?.kind);
    const discovered = (discovery?.models ?? []).filter((model) =>
        model.id.toLowerCase().includes(discoveryFilter.trim().toLowerCase()),
    );
    const addedIds = new Set(
        settings.models.filter((model) => model.connection_id === discovery?.connection.id).map((m) => m.model_id),
    );

    return (
        <section className="space-y-4">
            <div className="rounded-xl border border-slate-200 bg-slate-50 p-4 text-xs text-slate-600 dark:border-slate-800 dark:bg-slate-900/60 dark:text-slate-300">
                <p className="flex items-center gap-1.5 font-semibold text-slate-800 dark:text-slate-100">
                    <Sparkles className="h-3.5 w-3.5 text-[#2a9d8f]" /> AI is optional and only ever suggests.
                </p>
                <p className="mt-1">
                    Connect your own provider keys, pick the models you trust for each job, and AI features turn on once
                    a default model is set. People still review and post every entry. Keys are encrypted and never shown
                    again.
                </p>
                <p className="mt-1 font-medium text-slate-700 dark:text-slate-200">
                    When AI runs, the data for that job is sent to the provider you choose here, including statement
                    images and transaction descriptions. That provider&apos;s data terms apply.
                </p>
            </div>

            <Card
                title="Provider connections"
                description="Anthropic, OpenAI, Google Gemini, or any server that speaks the OpenAI API."
                action={
                    <button
                        type="button"
                        className={PRIMARY}
                        onClick={() => {
                            setFormError(null);
                            setEditingConnection(null);
                            setConnectionForm(EMPTY_CONNECTION);
                        }}
                    >
                        <Plus className="h-3.5 w-3.5" /> Add connection
                    </button>
                }
            >
                {settings.connections.length === 0 ? (
                    <p className="px-6 py-8 text-center text-sm text-slate-500 dark:text-slate-400">
                        No AI providers connected yet.
                    </p>
                ) : (
                    <ul className="divide-y divide-slate-100 dark:divide-slate-800">
                        {settings.connections.map((connection) => {
                            const status = STATUS_STYLE[connection.status];
                            return (
                                <li key={connection.id} className="flex flex-wrap items-center gap-3 px-6 py-3">
                                    <Plug className="h-4 w-4 text-slate-400" />
                                    <div className="min-w-0 flex-1">
                                        <p className="truncate text-sm font-semibold text-slate-900 dark:text-white">
                                            {connection.label}
                                        </p>
                                        <p className="truncate text-xs text-slate-500 dark:text-slate-400">
                                            {AI_PROVIDER_LABELS[connection.kind]}
                                            {connection.base_url ? ` · ${connection.base_url}` : ''} ·{' '}
                                            <span className="font-mono">{connection.key_mask}</span>
                                        </p>
                                    </div>
                                    <span
                                        className={`rounded-full px-2 py-0.5 text-[11px] font-semibold ${status.className}`}
                                    >
                                        {status.label}
                                    </span>
                                    <button
                                        type="button"
                                        className={SECONDARY}
                                        disabled={busy !== null}
                                        onClick={() => void testConnection(connection)}
                                    >
                                        <RefreshCw
                                            className={`h-3.5 w-3.5 ${busy === `test-${connection.id}` ? 'animate-spin' : ''}`}
                                        />
                                        Test &amp; load models
                                    </button>
                                    <button
                                        type="button"
                                        className={SECONDARY}
                                        onClick={() => {
                                            setFormError(null);
                                            setModelForm({
                                                id: null,
                                                connection_id: connection.id,
                                                model_id: '',
                                                display_name: '',
                                                capabilities: [],
                                                enabled: true,
                                                input_price_per_mtok: '',
                                                output_price_per_mtok: '',
                                                image_price: '',
                                            });
                                        }}
                                    >
                                        <Plus className="h-3.5 w-3.5" /> Model ID
                                    </button>
                                    <button
                                        type="button"
                                        className={ICON_BUTTON}
                                        aria-label={`Edit ${connection.label}`}
                                        onClick={() => {
                                            setFormError(null);
                                            setEditingConnection(connection);
                                            setConnectionForm({
                                                kind: connection.kind,
                                                label: connection.label,
                                                base_url: connection.base_url ?? '',
                                                api_key: '',
                                                supports_json_schema: connection.supports_json_schema,
                                            });
                                        }}
                                    >
                                        <Pencil className="h-3.5 w-3.5" />
                                    </button>
                                    <button
                                        type="button"
                                        className={ICON_BUTTON}
                                        aria-label={`Remove ${connection.label}`}
                                        onClick={() => setConnectionToDelete(connection)}
                                    >
                                        <Trash2 className="h-3.5 w-3.5" />
                                    </button>
                                </li>
                            );
                        })}
                    </ul>
                )}
            </Card>

            <Card
                title="Models"
                description="Tick what each model can do. Only ticked models are offered for that job; verify runs a small paid check call."
            >
                {settings.models.length === 0 ? (
                    <p className="px-6 py-8 text-center text-sm text-slate-500 dark:text-slate-400">
                        Test a connection to pick from its models, or add a model ID by hand.
                    </p>
                ) : (
                    <ul className="divide-y divide-slate-100 dark:divide-slate-800">
                        {settings.models.map((model) => (
                            <li key={model.id} className="space-y-2 px-6 py-3">
                                <div className="flex flex-wrap items-center gap-3">
                                    <div className="min-w-0 flex-1">
                                        <p
                                            className={`truncate text-sm font-semibold ${model.enabled ? 'text-slate-900 dark:text-white' : 'text-slate-400 line-through'}`}
                                        >
                                            {model.display_name || model.model_id}
                                        </p>
                                        <p className="truncate text-xs text-slate-500 dark:text-slate-400">
                                            {connectionsById.get(model.connection_id)?.label} ·{' '}
                                            <span className="font-mono">{model.model_id}</span>
                                            {model.input_price_per_mtok || model.output_price_per_mtok
                                                ? ` · $${model.input_price_per_mtok ?? '?'} in / $${model.output_price_per_mtok ?? '?'} out per 1M tokens`
                                                : ' · price unknown'}
                                        </p>
                                    </div>
                                    <label className="flex items-center gap-1.5 text-xs text-slate-600 dark:text-slate-300">
                                        <input
                                            type="checkbox"
                                            checked={model.enabled}
                                            disabled={busy !== null}
                                            onChange={() => void toggleModel(model)}
                                        />
                                        Enabled
                                    </label>
                                    <button
                                        type="button"
                                        className={ICON_BUTTON}
                                        aria-label={`Edit ${model.model_id}`}
                                        onClick={() => {
                                            setFormError(null);
                                            setModelForm(modelFormFrom(model));
                                        }}
                                    >
                                        <Pencil className="h-3.5 w-3.5" />
                                    </button>
                                    <button
                                        type="button"
                                        className={ICON_BUTTON}
                                        aria-label={`Remove ${model.model_id}`}
                                        onClick={() => setModelToDelete(model)}
                                    >
                                        <Trash2 className="h-3.5 w-3.5" />
                                    </button>
                                </div>
                                <div className="flex flex-wrap items-center gap-1.5">
                                    {model.capabilities.length === 0 && (
                                        <span className="text-[11px] text-slate-400">No capabilities declared</span>
                                    )}
                                    {model.capabilities.map((capability) => (
                                        <CapabilityChip
                                            key={capability}
                                            capability={capability}
                                            verified={model.verified_capabilities.includes(capability)}
                                        />
                                    ))}
                                    {model.capabilities
                                        .filter((capability) => AI_CAPABILITY_META[capability].verifiable)
                                        .map((capability) => (
                                            <button
                                                key={`verify-${capability}`}
                                                type="button"
                                                className="text-[11px] font-semibold text-[#2a9d8f] hover:underline disabled:opacity-50"
                                                disabled={busy !== null}
                                                onClick={() => void verify(model, capability)}
                                            >
                                                {busy === `verify-${model.id}-${capability}`
                                                    ? 'Checking…'
                                                    : `Verify ${AI_CAPABILITY_META[capability].label.toLowerCase()}`}
                                            </button>
                                        ))}
                                </div>
                            </li>
                        ))}
                    </ul>
                )}
            </Card>

            <Card
                title="Default models"
                description="The first model is tried first; the rest are fallbacks. A job with no model stays off."
            >
                <div className="divide-y divide-slate-100 dark:divide-slate-800">
                    {settings.capabilities.map((capability) => {
                        const chain = settings.defaults[capability] ?? [];
                        const eligible = settings.models.filter(
                            (model) =>
                                model.enabled && model.capabilities.includes(capability) && !chain.includes(model.id),
                        );
                        const move = (index: number, delta: number) => {
                            const next = [...chain];
                            const [item] = next.splice(index, 1);
                            next.splice(index + delta, 0, item);
                            void saveDefault(capability, next);
                        };
                        return (
                            <div key={capability} className="grid gap-3 px-6 py-4 sm:grid-cols-[200px_1fr]">
                                <div>
                                    <p className="text-sm font-semibold text-slate-900 dark:text-white">
                                        {AI_CAPABILITY_META[capability].label}
                                    </p>
                                    <p className="text-xs text-slate-500 dark:text-slate-400">
                                        {AI_CAPABILITY_META[capability].hint}
                                    </p>
                                </div>
                                <div className="space-y-2">
                                    {chain.length === 0 && (
                                        <p className="text-xs text-slate-400">Off: no model chosen.</p>
                                    )}
                                    {chain.map((id, index) => {
                                        const model = modelsById.get(id);
                                        if (!model) return null;
                                        return (
                                            <div
                                                key={id}
                                                className="flex items-center gap-2 rounded-lg border border-slate-200 px-3 py-1.5 text-sm dark:border-slate-700"
                                            >
                                                <span className="w-5 text-xs text-slate-400">{index + 1}.</span>
                                                <span className="flex-1 truncate text-slate-800 dark:text-slate-100">
                                                    {modelLabel(model)}
                                                </span>
                                                <button
                                                    type="button"
                                                    className={ICON_BUTTON}
                                                    aria-label="Move up"
                                                    disabled={index === 0 || busy !== null}
                                                    onClick={() => move(index, -1)}
                                                >
                                                    <ChevronUp className="h-3.5 w-3.5" />
                                                </button>
                                                <button
                                                    type="button"
                                                    className={ICON_BUTTON}
                                                    aria-label="Move down"
                                                    disabled={index === chain.length - 1 || busy !== null}
                                                    onClick={() => move(index, 1)}
                                                >
                                                    <ChevronDown className="h-3.5 w-3.5" />
                                                </button>
                                                <button
                                                    type="button"
                                                    className={ICON_BUTTON}
                                                    aria-label="Remove from chain"
                                                    disabled={busy !== null}
                                                    onClick={() =>
                                                        void saveDefault(
                                                            capability,
                                                            chain.filter((other) => other !== id),
                                                        )
                                                    }
                                                >
                                                    <X className="h-3.5 w-3.5" />
                                                </button>
                                            </div>
                                        );
                                    })}
                                    <select
                                        className={INPUT}
                                        value=""
                                        aria-label={`Add a ${AI_CAPABILITY_META[capability].label} model`}
                                        disabled={eligible.length === 0 || busy !== null}
                                        onChange={(event) =>
                                            event.target.value &&
                                            void saveDefault(capability, [...chain, event.target.value])
                                        }
                                    >
                                        <option value="">
                                            {eligible.length === 0
                                                ? 'No other enabled model declares this'
                                                : chain.length === 0
                                                  ? 'Choose a model…'
                                                  : 'Add a fallback…'}
                                        </option>
                                        {eligible.map((model) => (
                                            <option key={model.id} value={model.id}>
                                                {modelLabel(model)}
                                            </option>
                                        ))}
                                    </select>
                                </div>
                            </div>
                        );
                    })}
                </div>
            </Card>

            <Card
                title="Monthly limits"
                description="Optional. AI calls stop for the rest of the month once a limit is hit."
            >
                <form onSubmit={(event) => void saveBudget(event)} className="grid gap-4 px-6 py-4 sm:grid-cols-3">
                    <Field label="Budget (USD)" hint="Only models with prices count toward this.">
                        <input
                            className={INPUT}
                            inputMode="decimal"
                            placeholder="No limit"
                            value={budget.usd}
                            onChange={(event) => setBudget({ ...budget, usd: event.target.value })}
                        />
                    </Field>
                    <Field label="Request cap" hint="Every call counts, including failed ones.">
                        <input
                            className={INPUT}
                            inputMode="numeric"
                            placeholder="No limit"
                            value={budget.cap}
                            onChange={(event) => setBudget({ ...budget, cap: event.target.value })}
                        />
                    </Field>
                    <div className="flex items-end">
                        <button type="submit" className={PRIMARY} disabled={busy !== null}>
                            Save limits
                        </button>
                    </div>
                </form>
            </Card>

            <Modal
                open={connectionForm !== null}
                onClose={() => setConnectionForm(null)}
                title={editingConnection ? `Edit ${editingConnection.label}` : 'Add AI connection'}
                description="The key is encrypted at rest and only its last four characters are shown."
                size="md"
            >
                {connectionForm && (
                    <form onSubmit={(event) => void submitConnection(event)} className="space-y-4">
                        <Field label="Provider">
                            <select
                                className={INPUT}
                                value={connectionForm.kind}
                                disabled={editingConnection !== null}
                                onChange={(event) =>
                                    setConnectionForm({ ...connectionForm, kind: event.target.value as AiProviderKind })
                                }
                            >
                                {settings.provider_kinds.map((option) => (
                                    <option key={option.kind} value={option.kind}>
                                        {AI_PROVIDER_LABELS[option.kind]}
                                    </option>
                                ))}
                            </select>
                        </Field>
                        <Field label="Name" hint="Shown when choosing models, e.g. “OpenRouter free”.">
                            <input
                                className={INPUT}
                                required
                                maxLength={80}
                                value={connectionForm.label}
                                onChange={(event) =>
                                    setConnectionForm({ ...connectionForm, label: event.target.value })
                                }
                            />
                        </Field>
                        {kindOption?.requires_base_url && (
                            <Field label="Base URL" hint="The API root, e.g. https://openrouter.ai/api/v1">
                                <input
                                    className={INPUT}
                                    required
                                    type="url"
                                    value={connectionForm.base_url}
                                    onChange={(event) =>
                                        setConnectionForm({ ...connectionForm, base_url: event.target.value })
                                    }
                                />
                            </Field>
                        )}
                        <Field
                            label="API key"
                            hint={editingConnection ? `Leave blank to keep ${editingConnection.key_mask}.` : undefined}
                        >
                            <input
                                className={INPUT}
                                type="password"
                                autoComplete="off"
                                required={editingConnection === null}
                                value={connectionForm.api_key}
                                onChange={(event) =>
                                    setConnectionForm({ ...connectionForm, api_key: event.target.value })
                                }
                            />
                        </Field>
                        {kindOption?.requires_base_url && (
                            <label className="flex items-center gap-2 text-xs text-slate-600 dark:text-slate-300">
                                <input
                                    type="checkbox"
                                    checked={connectionForm.supports_json_schema}
                                    onChange={(event) =>
                                        setConnectionForm({
                                            ...connectionForm,
                                            supports_json_schema: event.target.checked,
                                        })
                                    }
                                />
                                Server supports strict JSON schema output
                            </label>
                        )}
                        {formError && <p className="text-xs text-rose-600 dark:text-rose-400">{formError}</p>}
                        <div className="flex justify-end gap-2">
                            <button type="button" className={SECONDARY} onClick={() => setConnectionForm(null)}>
                                Cancel
                            </button>
                            <button type="submit" className={PRIMARY} disabled={busy === 'connection-form'}>
                                {editingConnection ? 'Save' : 'Add connection'}
                            </button>
                        </div>
                    </form>
                )}
            </Modal>

            <Modal
                open={discovery !== null}
                onClose={() => setDiscovery(null)}
                title={`Models from ${discovery?.connection.label ?? ''}`}
                description="Add the models you want to use. You'll tick what each one can do next."
                size="lg"
            >
                <div className="space-y-3">
                    <input
                        className={INPUT}
                        placeholder="Filter models…"
                        value={discoveryFilter}
                        onChange={(event) => setDiscoveryFilter(event.target.value)}
                    />
                    <ul className="max-h-[50vh] divide-y divide-slate-100 overflow-y-auto rounded-lg border border-slate-200 dark:divide-slate-800 dark:border-slate-700">
                        {discovered.length === 0 && (
                            <li className="px-3 py-4 text-center text-xs text-slate-500">No models match.</li>
                        )}
                        {discovered.map((model) => (
                            <li key={model.id} className="flex items-center gap-3 px-3 py-2">
                                <span className="min-w-0 flex-1 truncate font-mono text-xs text-slate-800 dark:text-slate-100">
                                    {model.id}
                                </span>
                                {model.capability_hints.length > 0 && (
                                    <span className="text-[11px] text-slate-400">
                                        hints:{' '}
                                        {model.capability_hints.map((c) => AI_CAPABILITY_META[c].label).join(', ')}
                                    </span>
                                )}
                                {addedIds.has(model.id) ? (
                                    <span className="text-[11px] font-semibold text-emerald-600">Added</span>
                                ) : (
                                    <button
                                        type="button"
                                        className={SECONDARY}
                                        onClick={() => {
                                            if (!discovery) return;
                                            setFormError(null);
                                            setModelForm({
                                                id: null,
                                                connection_id: discovery.connection.id,
                                                model_id: model.id,
                                                display_name: model.display_name ?? '',
                                                capabilities: model.capability_hints,
                                                enabled: true,
                                                input_price_per_mtok: '',
                                                output_price_per_mtok: '',
                                                image_price: '',
                                            });
                                        }}
                                    >
                                        <Plus className="h-3.5 w-3.5" /> Add
                                    </button>
                                )}
                            </li>
                        ))}
                    </ul>
                </div>
            </Modal>

            <Modal
                open={modelForm !== null}
                onClose={() => setModelForm(null)}
                title={modelForm?.id ? 'Edit model' : 'Add model'}
                description="Only tick what you know this model can do. Provider hints are suggestions, not proof."
                size="md"
            >
                {modelForm && (
                    <form onSubmit={(event) => void submitModel(event)} className="space-y-4">
                        <Field label="Model ID" hint="Exactly as the provider names it, e.g. gpt-4.1-mini">
                            <input
                                className={`${INPUT} font-mono`}
                                required
                                disabled={modelForm.id !== null}
                                value={modelForm.model_id}
                                onChange={(event) => setModelForm({ ...modelForm, model_id: event.target.value })}
                            />
                        </Field>
                        <Field label="Display name" hint="Optional">
                            <input
                                className={INPUT}
                                maxLength={120}
                                value={modelForm.display_name}
                                onChange={(event) => setModelForm({ ...modelForm, display_name: event.target.value })}
                            />
                        </Field>
                        <fieldset className="space-y-2">
                            <legend className="text-xs font-semibold text-slate-700 dark:text-slate-200">
                                What this model can do
                            </legend>
                            {settings.capabilities.map((capability) => (
                                <label
                                    key={capability}
                                    className="flex items-start gap-2 text-xs text-slate-700 dark:text-slate-200"
                                >
                                    <input
                                        type="checkbox"
                                        className="mt-0.5"
                                        checked={modelForm.capabilities.includes(capability)}
                                        onChange={(event) =>
                                            setModelForm({
                                                ...modelForm,
                                                capabilities: event.target.checked
                                                    ? [...modelForm.capabilities, capability]
                                                    : modelForm.capabilities.filter((c) => c !== capability),
                                            })
                                        }
                                    />
                                    <span>
                                        <span className="font-semibold">{AI_CAPABILITY_META[capability].label}</span>
                                        <span className="text-slate-500 dark:text-slate-400">
                                            {' '}
                                            · {AI_CAPABILITY_META[capability].hint}
                                        </span>
                                    </span>
                                </label>
                            ))}
                        </fieldset>
                        <div className="grid gap-3 sm:grid-cols-3">
                            <Field label="Input $ / 1M tokens">
                                <input
                                    className={INPUT}
                                    inputMode="decimal"
                                    placeholder="Unknown"
                                    value={modelForm.input_price_per_mtok}
                                    onChange={(event) =>
                                        setModelForm({ ...modelForm, input_price_per_mtok: event.target.value })
                                    }
                                />
                            </Field>
                            <Field label="Output $ / 1M tokens">
                                <input
                                    className={INPUT}
                                    inputMode="decimal"
                                    placeholder="Unknown"
                                    value={modelForm.output_price_per_mtok}
                                    onChange={(event) =>
                                        setModelForm({ ...modelForm, output_price_per_mtok: event.target.value })
                                    }
                                />
                            </Field>
                            <Field label="$ per image">
                                <input
                                    className={INPUT}
                                    inputMode="decimal"
                                    placeholder="Unknown"
                                    value={modelForm.image_price}
                                    onChange={(event) =>
                                        setModelForm({ ...modelForm, image_price: event.target.value })
                                    }
                                />
                            </Field>
                        </div>
                        {formError && <p className="text-xs text-rose-600 dark:text-rose-400">{formError}</p>}
                        <div className="flex justify-end gap-2">
                            <button type="button" className={SECONDARY} onClick={() => setModelForm(null)}>
                                Cancel
                            </button>
                            <button type="submit" className={PRIMARY} disabled={busy === 'model-form'}>
                                {modelForm.id ? 'Save' : 'Add model'}
                            </button>
                        </div>
                    </form>
                )}
            </Modal>

            <ConfirmModal
                open={connectionToDelete !== null}
                title="Remove connection"
                message={`Remove ${connectionToDelete?.label ?? ''} and all of its models? AI jobs that use them fall back to other models or turn off.`}
                confirmLabel="Remove"
                destructive
                isLoading={busy === 'delete-connection'}
                onCancel={() => setConnectionToDelete(null)}
                onConfirm={() => {
                    const target = connectionToDelete;
                    if (!target) return;
                    void run('delete-connection', () =>
                        aiRequest<AiSettingsPayload>('DELETE', url(`/connections/${target.id}`)),
                    ).then((payload) => {
                        if (payload) apply(payload);
                        setConnectionToDelete(null);
                    });
                }}
            />
            <ConfirmModal
                open={modelToDelete !== null}
                title="Remove model"
                message={`Remove ${modelToDelete?.model_id ?? ''}? It is taken out of every default chain.`}
                confirmLabel="Remove"
                destructive
                isLoading={busy === 'delete-model'}
                onCancel={() => setModelToDelete(null)}
                onConfirm={() => {
                    const target = modelToDelete;
                    if (!target) return;
                    void run('delete-model', () =>
                        aiRequest<AiSettingsPayload>('DELETE', url(`/models/${target.id}`)),
                    ).then((payload) => {
                        if (payload) apply(payload);
                        setModelToDelete(null);
                    });
                }}
            />
        </section>
    );
}
